import { invoke } from '@tauri-apps/api/core'
import { isEqual } from 'es-toolkit/compat'

import { bootConfigSchema, DefaultBootConfig } from '@shared/data/bootConfig/bootConfigSchemas'
import { DefaultPreferences } from '@shared/data/preference/preferenceSchemas'
import type {
  UnifiedPreferenceKeyType as Key,
  UnifiedPreferenceType as Preferences
} from '@shared/data/preference/preferenceTypes'
import { BOOT_CONFIG_PREFIX, isPublicBootConfigKey, toBootConfigKey } from '@shared/data/preference/preferenceUtils'
import { WebSearchProviderOverridesSchema } from '@shared/data/presets/webSearchProviders'
import { Sequencer } from '@shared/utils/async/Sequencer'

import type { Bridge } from '../contract'
import { getDefaultModelId, getProxy, setDefaultModelId, setProxy } from '../providers/state'
import { list, patch } from '../records'
import { copyForIpc, installCache } from './cache'

export { setSharedCache } from './cache'

type Updates = Partial<Preferences>
type Listener = (key: Key, value: Preferences[Key]) => void
const clipboardAtStartup = 'feature.quick_assistant.read_clipboard_at_startup'
const remoteDebugging = 'BootConfig.app.remote_debugging.enabled'
const defaults = {
  ...DefaultPreferences.default,
  [clipboardAtStartup]: false,
  // Detect locally unless the user explicitly selects model-assisted language detection.
  'feature.translate.auto_detection_method': 'franc',
  ...Object.fromEntries(
    Object.entries(DefaultBootConfig)
      .map(([key, value]) => [BOOT_CONFIG_PREFIX + key, value] as const)
      .filter(([key]) => isPublicBootConfigKey(key))
  )
} as Preferences

const listeners = new Set<Listener>()
const subscribed = new Set<Key>()
let options = { ...defaults }
let bridge: Bridge
let channel: BroadcastChannel
let systemDark: MediaQueryList
// Serialize shortcut repeats with writes, including the read in each zoom adjustment.
const writes = new Sequencer()

function checkKey(key: string): asserts key is Key {
  if (!Object.hasOwn(defaults, key)) throw new Error('未知或不可访问的偏好项。')
}

function containsCredential(key: string, value: unknown): boolean {
  if (!value) return false
  if (
    /(^|\.)(api_?keys?|token|pass|password|access_key_id|secret_access_key|githubToken|basicAuthPassword)$/i.test(key)
  ) {
    return !Array.isArray(value) || value.length > 0
  }
  return typeof value === 'object' && Object.entries(value).some(([k, v]) => containsCredential(k, v))
}

export function getPreference<K extends Key>(key: K): Preferences[K] {
  checkKey(key)
  return copyForIpc(options[key])
}

function nativeTheme() {
  const theme = options['ui.theme_mode']
  return theme === 'system' ? (systemDark.matches ? 'dark' : 'light') : theme
}

async function applyAppearance(next: Preferences) {
  const zoom = next['app.zoom_factor']
  await invoke('apply_window_appearance', { zoom, theme: next['ui.theme_mode'] })
  document.documentElement.style.setProperty('--rs-page-zoom', String(zoom))
}

function notify(changes: Updates, broadcast = true) {
  Object.assign(options, changes)
  if (broadcast) channel.postMessage(changes)
  for (const key of Object.keys(changes) as Key[]) {
    if (key === 'ui.theme_mode') bridge.emit('system.native_theme_updated', nativeTheme())
    if (subscribed.has(key)) for (const listener of listeners) listener(key, getPreference(key))
  }
}

function providerFields(model: string | null, proxy: string | null, stored: Updates): Updates {
  return {
    'chat.default_model_id': model,
    'app.proxy.mode': proxy === null ? 'system' : proxy || stored['app.proxy.mode'] === 'custom' ? 'custom' : 'none',
    'app.proxy.url': proxy || stored['app.proxy.url'] || ''
  }
}

export async function refreshProviderPreferences() {
  const [model, proxy] = await Promise.all([getDefaultModelId(), getProxy()])
  notify(providerFields(model, proxy, options))
}

function proxyAddress(config: Preferences) {
  switch (config['app.proxy.mode']) {
    case 'system':
      return null
    case 'none':
      return ''
    case 'custom':
      return config['app.proxy.url']
    default:
      throw new Error('代理模式无效。')
  }
}

async function commit(updates: Updates) {
  const changes: Updates = {}
  for (const [key, value] of Object.entries(updates)) {
    checkKey(key)
    if (key === remoteDebugging && value !== false) throw new Error('WKWebView 不支持 CDP。')
    if (value === undefined) throw new Error('偏好值不能为空。')
    if (isEqual(options[key], value)) continue
    if (key === 'chat.web_search.provider_overrides') {
      const overrides = WebSearchProviderOverridesSchema.parse(value)
      changes[key] = await invoke<Preferences[typeof key]>('set_web_credentials', { overrides })
      continue
    }
    if (containsCredential(key, value)) throw new Error('凭据不能保存到普通偏好中。')
    if (isPublicBootConfigKey(key)) bootConfigSchema.shape[toBootConfigKey(key)].parse(value)
    Object.assign(changes, { [key]: value })
  }
  if (!Object.keys(changes).length) return
  if (changes['app.developer_mode.enabled'] && !options['app.user.id'] && !changes['app.user.id']) {
    changes['app.user.id'] = crypto.randomUUID()
  }
  const next = { ...options, ...changes }
  const stored = { ...changes }
  const remove: string[] = []
  const model = changes['chat.default_model_id']
  if (model !== undefined && !model) throw new Error('请选择可用的默认模型。')
  delete stored['chat.default_model_id']
  delete stored['chat.web_search.provider_overrides']

  // The active endpoint belongs to Rust settings. Keep only an inactive custom URL
  // or the distinction between an empty custom form and an explicit direct connection.
  const proxy = proxyAddress(next)
  const oldProxy = proxyAddress(options)
  if ('app.proxy.mode' in changes || 'app.proxy.url' in changes) {
    delete stored['app.proxy.mode']
    delete stored['app.proxy.url']
    if (next['app.proxy.mode'] === 'custom' && !proxy) stored['app.proxy.mode'] = 'custom'
    else remove.push('app.proxy.mode')
    if (next['app.proxy.mode'] !== 'custom' && next['app.proxy.url']) {
      const url = new URL(next['app.proxy.url'])
      if (url.username || url.password || url.search || url.hash) throw new Error('代理地址不能包含凭据或查询参数。')
      stored['app.proxy.url'] = next['app.proxy.url']
    } else remove.push('app.proxy.url')
  }
  const appearance = 'app.zoom_factor' in changes || 'ui.theme_mode' in changes
  if (appearance) await applyAppearance(next)
  try {
    if (model) await setDefaultModelId(model)
    if (proxy !== oldProxy) await setProxy(proxy)
    if (Object.keys(stored).length || remove.length) await patch('preferences', stored, remove)
  } catch (error) {
    if (appearance) await applyAppearance(options)
    if (proxy !== oldProxy) await setProxy(oldProxy)
    if (model && options['chat.default_model_id']) await setDefaultModelId(options['chat.default_model_id'])
    throw error
  }
  notify(changes)
}

function setMultiple(updates: Updates) {
  const snapshot = copyForIpc(updates)
  return writes.queue(() => commit(snapshot))
}

export function setPreference<K extends Key>(key: K, value: Preferences[K]) {
  return setMultiple({ [key]: value })
}

export function adjustZoom(delta: number, reset = false) {
  return writes.queue(async () => {
    const current = options['app.zoom_factor']
    const zoom = reset ? 1 : Number((current + delta).toFixed(1))
    if (zoom >= 0.5 && zoom <= 2 && (reset || delta !== 0)) await commit({ 'app.zoom_factor': zoom })
    return options['app.zoom_factor']
  })
}

export function install(target: Bridge) {
  bridge = target
  installCache(bridge)
  systemDark = window.matchMedia('(prefers-color-scheme: dark)')
  const updateTheme = () => {
    if (options['ui.theme_mode'] === 'system') bridge.emit('system.native_theme_updated', nativeTheme())
  }
  systemDark.addEventListener('change', updateTheme)
  channel = new BroadcastChannel('neutron-rs.preferences')
  window.addEventListener(
    'pagehide',
    () => {
      systemDark.removeEventListener('change', updateTheme)
      channel.close()
    },
    { once: true }
  )
  channel.onmessage = (event) => {
    const changes: Updates = event.data
    void writes
      .queue(async () => {
        if ('app.zoom_factor' in changes || 'ui.theme_mode' in changes)
          await applyAppearance({ ...options, ...changes })
        notify(changes, false)
      })
      .catch((error) => reportError(error))
  }
  bridge.ready(async () => {
    const [saved, model, proxy] = await Promise.all([list<unknown>('preferences'), getDefaultModelId(), getProxy()])
    const stored = Object.fromEntries(Object.entries(saved).filter(([key]) => Object.hasOwn(defaults, key)))
    const menu = stored['menu.presentation_mode']
    document.documentElement.dataset.rsMenuMode = menu === 'cherry' || menu === 'native' ? menu : ''
    options = {
      ...defaults,
      ...stored,
      ...providerFields(model, proxy, stored),
      [remoteDebugging]: false
    }
    if (options['app.developer_mode.enabled'] && !options['app.user.id']) {
      await commit({ 'app.user.id': crypto.randomUUID() })
    }
    await applyAppearance(options)
  })
  bridge.rpc('app.adjust_zoom', ({ delta, reset }) => adjustZoom(delta, reset))
  bridge.rpc('system.get_native_theme', nativeTheme)
  bridge.expose('preference', {
    get: async (key: Key) => getPreference(key),
    set: setPreference,
    getMultipleRaw: async (keys: Key[]) => Object.fromEntries(keys.map((key) => [key, getPreference(key)])),
    setMultiple,
    getAll: async () => copyForIpc(options),
    async subscribe(keys: Key[]) {
      keys.forEach(checkKey)
      for (const key of keys) subscribed.add(key)
    },
    onChanged(callback: Listener) {
      const listener: Listener = (key, value) => callback(key, value)
      listeners.add(listener)
      return () => listeners.delete(listener)
    }
  })
}
