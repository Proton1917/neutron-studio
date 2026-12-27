import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

import { IpcChannel } from '@shared/IpcChannel'
import type { ShortcutPreferenceKey } from '@shared/types/shortcut'
import { resolveCommandByKeybinding } from '@shared/utils/command'
import { resolveSafeExternalUrl } from '@shared/utils/externalUrlSafety'
import { getShortcutBindingFromKeyboardEvent } from '@shared/utils/shortcut'

import type { Bridge } from '../contract'
import { getPreference } from '../preferences'
import { mainAction, popupHandler } from './menu'
import { installNavigation } from './navigation'

const mainland = new Set([
  'Asia/Shanghai',
  'Asia/Chongqing',
  'Asia/Chungking',
  'Asia/Harbin',
  'Asia/Kashgar',
  'Asia/Urumqi',
  'PRC'
])
const commands = {
  'new-topic': 'topic.create',
  'toggle-sidebar': 'app.sidebar.toggle',
  search: 'app.search'
} as const

type External = string | { url: string; options?: { activate?: boolean } }
type Conflict = { key: ShortcutPreferenceKey; accelerator?: string; hasConflict: boolean }
type NativeEvent =
  | { kind: 'focus'; value: boolean }
  | { kind: 'fullscreen'; value: boolean }
  | { kind: 'move'; x: number; y: number }

function edition() {
  return mainland.has(Intl.DateTimeFormat().resolvedOptions().timeZone) ||
    new Intl.Locale(navigator.language).region === 'CN'
    ? 'cn'
    : 'global'
}

async function openExternal(input: External) {
  const { url, options } = typeof input === 'string' ? { url: input, options: undefined } : input
  const safe = resolveSafeExternalUrl(url)
  if (!safe) throw new Error('无法打开不受支持的链接。')
  await invoke('desktop_open', { url: safe.url, activate: options?.activate ?? true })
}

async function windowAction(kind: string, options: Record<string, unknown> = {}) {
  return (await invoke('desktop_window', { action: { kind, ...options } })) ?? undefined
}

function info(request: string) {
  return invoke('desktop_info', { request })
}

function installPaths(bridge: Bridge) {
  type AppInfo = { homePath: string; logsPath: string; appDataPath: string }
  const paths = () => invoke<AppInfo>('desktop_info', { request: 'app' })
  async function resolvePath(value: string) {
    if (!value.startsWith('/')) value = (await paths()).homePath + '/' + value.replace(/^~(?:\/|$)/, '')
    const parts: string[] = []
    for (const part of value.split('/')) {
      if (part === '..') parts.pop()
      else if (part && part !== '.') parts.push(part)
    }
    return '/' + parts.join('/')
  }
  const select = () => window.api.file.selectFolder()
  const hasWritePermission = async (path: string) => windowAction('canWrite', { path: await resolvePath(path) })
  const isPathInside = async (child: string, parent: string) => {
    const [path, root] = await Promise.all([resolvePath(child), resolvePath(parent)])
    return root === '/' || path === root || path.startsWith(root + '/')
  }
  bridge.expose('select', select)
  bridge.expose('resolvePath', resolvePath)
  bridge.expose('isPathInside', isPathInside)
  bridge.expose('hasWritePermission', hasWritePermission)
  bridge.handle(IpcChannel.App_Select, select)
  bridge.handle(IpcChannel.App_ResolvePath, resolvePath)
  bridge.handle(IpcChannel.App_IsPathInside, isPathInside)
  bridge.handle(IpcChannel.App_HasWritePermission, hasWritePermission)
  bridge.rpc('app.get_info', paths)
  bridge.rpc('system.shell.open_path', async (path) => {
    const { appDataPath, logsPath } = await paths()
    if (path === appDataPath || path === logsPath) return windowAction('revealData', { logs: path === logsPath })
    const { openFile } = await import('../files')
    return openFile(path)
  })
}

function nativeCommand(id: string, open: (path: string) => void) {
  if (Object.hasOwn(commands, id)) {
    const target = document.activeElement ?? document
    target.dispatchEvent(
      new CustomEvent('neutron:menu-command', {
        bubbles: true,
        detail: commands[id as keyof typeof commands]
      })
    )
    return
  }
  if (id === 'files') return open('/app/files')
  if (id === 'legacy') return import('../legacy').then((module) => module.openLegacy())
  return mainAction(id === 'settings' ? 'app.settings.open' : id, open)
}

function zoomKeys(event: KeyboardEvent, open: (path: string) => void) {
  if (!event.metaKey || event.isComposing || event.defaultPrevented || event.keyCode === 229) return
  const command = resolveCommandByKeybinding({
    binding: getShortcutBindingFromKeyboardEvent(event, 'darwin'),
    preferences: {
      'app.zoom.in': getPreference('shortcut.app.zoom.in'),
      'app.zoom.out': getPreference('shortcut.app.zoom.out'),
      'app.zoom.reset': getPreference('shortcut.app.zoom.reset')
    },
    context: { platform: 'darwin' },
    platform: 'darwin',
    scope: 'main',
    canExecuteCommand: (id) => id.startsWith('app.zoom.')
  })
  if (!command) return
  event.preventDefault()
  event.stopPropagation()
  void mainAction(command, open)
}

export function install(bridge: Bridge) {
  installPaths(bridge)
  const open = installNavigation(bridge)
  const popup = popupHandler(open)
  const quote = (text: string) => bridge.channel(IpcChannel.App_QuoteToMain, text)
  const hostname = () => info('hostname')
  bridge.expose('command', { showNativePopupMenu: popup })
  bridge.expose('shell', {
    openExternal: (url: string, options?: { activate?: boolean }) => openExternal({ url, options })
  })
  bridge.expose('system', { getHostname: hostname })
  bridge.expose('quoteToMainWindow', quote)
  bridge.expose('shortcut', {
    onRegistrationConflict(callback: (value: Conflict) => void) {
      return window.electron.ipcRenderer.on(IpcChannel.Shortcut_RegistrationConflict, (_event, value: Conflict) =>
        callback(value)
      )
    }
  })
  bridge.handle(IpcChannel.NativeCommandPopupMenu_Show, popup)
  bridge.handle(IpcChannel.System_GetHostname, hostname)
  bridge.handle(IpcChannel.App_QuoteToMain, quote)
  bridge.rpc('app.edition.get', edition)
  bridge.rpc('app.relaunch', () => windowAction('relaunch'))
  bridge.rpc('window.close', () => windowAction('close'))
  bridge.rpc('window.is_full_screen', () => windowAction('fullscreen'))
  bridge.rpc('window.set_full_screen', (value) => windowAction('setFullscreen', { value }))
  bridge.rpc('window.sub.set_always_on_top', () => false)
  bridge.rpc('window.main.reload', () => windowAction('reload'))
  bridge.rpc('window.main.set_minimum_size', ({ width, height }) => windowAction('minimum', { width, height }))
  bridge.rpc('window.main.reset_minimum_size', () => windowAction('resetMinimum'))
  bridge.rpc('system.get_device_type', () => 'mac')
  bridge.rpc('system.toggle_dev_tools', () => windowAction('devtools'))
  bridge.rpc('system.get_fonts', () => info('fonts'))
  bridge.rpc('system.mac.screen_capture_status', () => info('screenCaptureStatus'))
  bridge.rpc('system.mac.request_screen_capture', () => info('requestScreenCapture'))
  bridge.rpc('system.mac.open_screen_capture_settings', () => windowAction('screenCaptureSettings'))
  bridge.rpc('system.shell.open_external_website', openExternal)
  bridge.rpc('system.shell.open_website', openExternal)
  // WebKit manages the browsing cache; never point Electron cleanup or relocation at the RS profile.
  bridge.rpc('app.cache_cleanup.inspect', ({ groups }) => ({
    results: groups.map((group: string) => ({
      group,
      size: { bytes: null, accuracy: 'unavailable', completeness: 'partial' }
    }))
  }))
  bridge.rpc('app.cache_cleanup.run', ({ groups }) => ({
    results: groups.map((group: string) => ({ group, status: 'skipped' }))
  }))
  for (const route of [
    'app.data_reset.request',
    'app.user_data_relocation.inspect',
    'app.user_data_relocation.request'
  ]) {
    bridge.rpc(route, () => {
      throw new Error('RS 使用独立资料目录，暂不支持迁移或重置。')
    })
  }
  bridge.rpc('app.mobile.get_android_download_url', () => {
    throw new Error('此版本仅提供 macOS 客户端。')
  })

  bridge.ready(async () => {
    const off = await Promise.all([
      listen<string>('desktop-action', (event) => {
        void nativeCommand(event.payload, open)
      }),
      listen<NativeEvent>('desktop-window', ({ payload }) => {
        if (payload.kind === 'fullscreen') bridge.emit('window.fullscreen_changed', payload.value)
        else if (payload.kind === 'focus') bridge.channel(payload.value ? 'window:focus' : 'window:blur')
        else bridge.channel('window:move', [payload.x, payload.y])
      })
    ])
    const zoom = (event: KeyboardEvent) => zoomKeys(event, open)
    window.addEventListener('keydown', zoom, true)
    window.addEventListener(
      'pagehide',
      () => {
        window.removeEventListener('keydown', zoom, true)
        for (const stop of off) stop()
      },
      { once: true }
    )
  })
}
