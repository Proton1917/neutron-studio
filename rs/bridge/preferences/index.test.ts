// @vitest-environment jsdom
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import { ThemeMode } from '@shared/data/preference/preferenceTypes'

import { createBridge } from '../runtime'

const profile = vi.hoisted(() => ({
  records: {} as Record<string, Record<string, unknown>>,
  model: '',
  proxy: null as string | null,
  topic: '',
  zoom: 0,
  fail: false
}))

vi.mock('@tauri-apps/api/core', () => ({
  async invoke(command: string, input: any) {
    switch (command) {
      case 'apply_window_appearance':
        profile.zoom = input.zoom
        return
      case 'get_settings':
        return {
          models: [
            { id: 'router', protocol: 'openRouter', model: 'example', endpoint: 'https://openrouter.ai/api/v1' },
            { id: 'native', protocol: 'responses', model: 'example', endpoint: 'https://api.openai.com/v1' }
          ],
          defaultModel: profile.model,
          proxy: profile.proxy
        }
      case 'save_settings':
        profile.model = input.settings.defaultModel
        profile.proxy = input.settings.proxy
        return { ...input.settings }
      case 'read_records':
        if (input.scope === 'providers' && input.key === 'metadata') {
          return {
            models: {},
            order: [],
            providers: {
              openrouter: { id: 'openrouter', apiKeys: [] },
              openai: { id: 'openai', apiKeys: [] }
            }
          }
        }
        return { ...profile.records[input.scope] }
      case 'patch_records': {
        if (profile.fail) throw new Error('写入失败')
        const records = (profile.records[input.scope] ??= {})
        for (const key of input.deletions) delete records[key]
        Object.assign(records, input.updates)
        return
      }
      case 'library_index':
        return { topicId: profile.topic }
      case 'select_topic':
        profile.topic = input.topicId
        return
      default:
        throw new Error(command)
    }
  }
}))

const dark = Object.assign(new EventTarget(), { matches: false })

async function open() {
  vi.resetModules()
  const runtime = createBridge()
  const preferences = await import('./index')
  preferences.install(runtime.bridge)
  await runtime.start()
  return preferences
}

beforeEach(() => {
  profile.model = 'router'
  profile.topic = 'first'
  profile.proxy = null
  profile.records = {}
  profile.fail = false
  dark.matches = false
  vi.stubGlobal('matchMedia', () => dark)
})

afterEach(() => {
  window.dispatchEvent(new Event('pagehide'))
  localStorage.clear()
  vi.unstubAllGlobals()
})

test('旧资料默认隐藏 Pro 分支，显式选择在重开后保留', async () => {
  const key = 'app.developer_mode.pro_branch_view'
  await open()
  expect(await window.api.preference.get(key)).toBe(false)
  await window.api.preference.set(key, true)
  window.dispatchEvent(new Event('pagehide'))
  await open()
  expect(await window.api.preference.get(key)).toBe(true)
})

test('客户端 ID 仅在开启开发者模式时本地创建，重开不变且不假报已开启 CDP', async () => {
  const cdp = 'BootConfig.app.remote_debugging.enabled'
  await open()
  await window.api.preference.set('app.developer_mode.pro_branch_view', true)
  expect(await window.api.preference.get('app.user.id')).toBe('')
  await window.api.preference.set('app.developer_mode.enabled', true)
  const id = await window.api.preference.get('app.user.id')
  expect(id).toMatch(/^[0-9a-f-]{36}$/)
  await expect(window.api.preference.set(cdp, true)).rejects.toThrow('CDP')
  window.dispatchEvent(new Event('pagehide'))
  profile.records.preferences[cdp] = true
  await open()
  expect(await window.api.preference.get(cdp)).toBe(false)
  expect(await window.api.preference.get('app.user.id')).toBe(id)
})

test('原版 PreferenceService 预载公开默认值，收到批量变化并在重开后恢复', async () => {
  await open()
  const { preferenceService } = await import('@data/PreferenceService')
  await preferenceService.preloadAll()
  expect(preferenceService.isFullyCached()).toBe(true)
  expect(preferenceService.getCachedValue('chat.narrow_mode')).toBe(true)
  expect(preferenceService.getCachedValue('chat.message.font_size')).toBe(14)
  expect(preferenceService.getCachedValue('feature.translate.auto_detection_method')).toBe('franc')
  expect(preferenceService.getCachedValue('feature.translate.model_id')).toBeNull()
  expect(preferenceService.getCachedValue('chat.input.translate.auto_translate_with_space')).toBe(false)
  expect(preferenceService.getCachedValue('BootConfig.app.disable_hardware_acceleration')).toBe(false)
  expect(await window.api.preference.getAll()).not.toHaveProperty(['BootConfig.temp.user_data_relocation'])
  await window.api.preference.setMultiple({ 'chat.narrow_mode': false, 'chat.message.font': 'serif' })
  await window.api.preference.set('feature.translate.auto_detection_method', 'auto')
  expect(preferenceService.getCachedValue('chat.narrow_mode')).toBe(false)
  expect(preferenceService.getCachedValue('chat.message.font')).toBe('serif')
  preferenceService.cleanup()
  window.dispatchEvent(new Event('pagehide'))
  await open()
  expect(await window.api.preference.get('feature.translate.auto_detection_method')).toBe('auto')
  expect(await window.api.preference.getMultipleRaw(['chat.narrow_mode', 'chat.message.font'])).toEqual({
    'chat.narrow_mode': false,
    'chat.message.font': 'serif'
  })
})

test('同一资料的订阅者收到偏好和共享缓存变化，发出缓存的窗口不收到重复通知', async () => {
  await open()
  const peer = window.api
  const changes: unknown[] = []
  await peer.preference.subscribe(['chat.message.font_size'])
  peer.preference.onChanged((key, value) => changes.push([key, value]))
  peer.cache.onSync((message) => {
    if (message.key === 'mcp.tools.example') changes.push(message.value)
  })
  await open()
  const echoed: unknown[] = []
  window.api.cache.onSync((message) => echoed.push(message))
  await window.api.preference.setMultiple({ 'chat.message.font_size': 18, 'chat.narrow_mode': false })
  window.api.cache.broadcastSync({ type: 'shared', key: 'mcp.tools.example', value: ['count'] })
  await vi.waitFor(() => expect(changes).toHaveLength(2))
  expect(changes).toContainEqual(['chat.message.font_size', 18])
  expect(changes).toContainEqual(['count'])
  expect(await peer.preference.get('chat.narrow_mode')).toBe(false)
  expect(echoed).toEqual([])
})

test('菜单保留未指定状态，重开后才采用明确选择', async () => {
  await open()
  expect(document.documentElement.dataset.rsMenuMode).toBe('')
  await window.api.preference.set('menu.presentation_mode', 'native')
  expect(document.documentElement.dataset.rsMenuMode).toBe('')
  window.dispatchEvent(new Event('pagehide'))
  await open()
  expect(document.documentElement.dataset.rsMenuMode).toBe('native')
  await window.api.preference.set('menu.presentation_mode', 'cherry')
  window.dispatchEvent(new Event('pagehide'))
  await open()
  expect(document.documentElement.dataset.rsMenuMode).toBe('cherry')
})

test('连续缩放依次使用最新值，写入失败时恢复窗口并保留原偏好', async () => {
  const { adjustZoom } = await open()
  const zoom = await Promise.all([adjustZoom(-0.1), adjustZoom(-0.1), adjustZoom(0.1)])
  expect(zoom).toEqual([0.9, 0.8, 0.9])
  expect(await adjustZoom(-0.5)).toBe(0.9)
  expect(document.documentElement.style.getPropertyValue('--rs-page-zoom')).toBe('0.9')
  profile.fail = true
  await expect(adjustZoom(0.1)).rejects.toThrow('写入失败')
  expect(profile.zoom).toBe(0.9)
  expect(await window.api.preference.get('app.zoom_factor')).toBe(0.9)
  profile.fail = false
  expect(await window.api.ipcApi.request('app.adjust_zoom', { delta: 0, reset: true })).toEqual({ ok: true, data: 1 })
})

test('跟随系统时才接收系统明暗变化，取消订阅后不再收到通知', async () => {
  await open()
  const seen: unknown[] = []
  const off = window.api.ipcApi.on('system.native_theme_updated', (value) => seen.push(value))
  await window.api.preference.set('ui.theme_mode', ThemeMode.dark)
  dark.dispatchEvent(new Event('change'))
  await window.api.preference.set('ui.theme_mode', ThemeMode.system)
  dark.matches = true
  dark.dispatchEvent(new Event('change'))
  off()
  dark.dispatchEvent(new Event('change'))
  expect(seen).toEqual(['dark', 'light', 'dark'])
})

test('默认模型和生效代理经供应商设置读写，离开自定义模式保留地址', async () => {
  await open()
  expect(await window.api.preference.get('chat.default_model_id')).toBe('openrouter::example')
  await window.api.preference.set('chat.default_model_id', 'openai::example')
  expect(profile.model).toBe('native')
  await window.api.preference.set('app.proxy.mode', 'custom')
  expect(profile.proxy).toBe('')
  await window.api.preference.set('app.proxy.url', 'http://127.0.0.1:3128')
  expect(profile.proxy).toBe('http://127.0.0.1:3128')
  expect(profile.records.preferences).toEqual({})
  await window.api.preference.set('app.proxy.mode', 'system')
  expect(profile.proxy).toBeNull()
  window.dispatchEvent(new Event('pagehide'))
  await open()
  expect(await window.api.preference.get('app.proxy.url')).toBe('http://127.0.0.1:3128')
  expect(await window.api.preference.get('chat.default_model_id')).toBe('openai::example')
})

test('非法批量写入不会部分保存，凭据字段不得进入 records', async () => {
  await open()
  const rejected = { 'chat.message.font_size': 17, 'BootConfig.temp.user_data_relocation': null }
  await expect(window.api.preference.setMultiple(rejected)).rejects.toThrow()
  await expect(window.api.preference.set('feature.api_gateway.api_key', 'placeholder')).rejects.toThrow()
  expect(await window.api.preference.get('chat.message.font_size')).toBe(14)
  expect(profile.records).toEqual({})
})

test('布局和上次选中话题可重开，临时话题、历史及已过期共享状态不进入持久记录', async () => {
  const { setSharedCache } = await open()
  const api = window.api.cache
  const { cacheService } = await import('@data/CacheService')
  expect(cacheService.getPersist('ui.chat.last_used_topic_id')).toBe('first')
  cacheService.setPersist('ui.chat.sidebar.width', 200)
  cacheService.setPersist('ui.chat.last_used_topic_id', 'next')
  await vi.waitFor(() => expect(profile.topic).toBe('next'))
  const { temporary, iso } = await import('../library/state')
  temporary.set('temporary', { orderKey: 'a0', createdAt: iso(), updatedAt: iso(), isNameManuallyEdited: false })
  cacheService.setPersist('ui.chat.last_used_topic_id', 'temporary')
  expect(cacheService.getPersist('ui.chat.last_used_topic_id')).toBe('next')
  cacheService.setPersist('ui.composer.input_history', ['草稿'])
  const seen: unknown[] = []
  const off = api.onSync((message) => seen.push(message.value))
  setSharedCache('mcp.tools.example', ['count'])
  setSharedCache('mcp.status.example', 'stale', Date.now() - 1000)
  off()
  setSharedCache('mcp.tools.example', undefined)
  expect(seen).toEqual([['count'], 'stale'])
  expect(await api.getAllShared()).toEqual({ 'network.online': { value: navigator.onLine } })
  expect(profile.records.cache).toEqual({ 'ui.chat.sidebar.width': 200 })
  cacheService.cleanup()
  window.dispatchEvent(new Event('pagehide'))
  localStorage.clear()
  await open()
  expect(JSON.parse(localStorage.getItem('cs_cache_persist')!)).toEqual({
    'ui.chat.sidebar.width': 200,
    'ui.chat.last_used_topic_id': 'next'
  })
})

test('快捷助手剪贴板默认关闭，用户主动开启后重开保留，关闭后不再读取', async () => {
  const key = 'feature.quick_assistant.read_clipboard_at_startup'
  await open()
  expect(await window.api.preference.get(key)).toBe(false)
  await window.api.preference.set(key, true)
  window.dispatchEvent(new Event('pagehide'))
  await open()
  expect(await window.api.preference.get(key)).toBe(true)
  await window.api.preference.set(key, false)
  expect(profile.records.preferences[key]).toBe(false)
})

test('助手推荐的隐藏选择跨非持久化窗口恢复', async () => {
  await open()
  const key = 'ui.chat.profile_pane.hidden_starters'
  const { cacheService } = await import('@data/CacheService')
  cacheService.setPersist(key, ['assistant:math'])
  await vi.waitFor(() => expect(profile.records.cache?.[key]).toEqual(['assistant:math']))
  cacheService.cleanup()
  window.dispatchEvent(new Event('pagehide'))
  localStorage.clear()
  await open()
  const reopened = await import('@data/CacheService')
  expect(reopened.cacheService.getPersist(key)).toEqual(['assistant:math'])
  reopened.cacheService.cleanup()
})
