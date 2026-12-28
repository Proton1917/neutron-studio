import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

import { IpcChannel } from '@shared/IpcChannel'
import type { ShortcutPreferenceKey } from '@shared/types/shortcut'
import { resolveCommandByKeybinding } from '@shared/utils/command'
import { getShortcutBindingFromKeyboardEvent } from '@shared/utils/shortcut'

import type { Bridge } from '../contract'
import { changed } from '../library/relations'
import { getPreference } from '../preferences'

const shortcut = 'shortcut.quick_assistant.toggle'
const keys = [shortcut, 'shortcut.app.window.show', 'feature.quick_assistant.enabled'] as const
type Conflict = { key: ShortcutPreferenceKey; hasConflict: boolean }
type Registrations = { active: ShortcutPreferenceKey[]; conflicts: ShortcutPreferenceKey[] }

export function quick<T = void>(kind: string, fields?: Record<string, unknown>) {
  return invoke<T>('quick_assistant', { action: { kind, ...fields } })
}

async function openSaved(bridge: Bridge, id: string, title: string) {
  changed(bridge, [id])
  bridge.changed([
    { endpoint: '/ai-usage-records', kind: 'membership' },
    { endpoint: '/ai-usage-records/stats' },
    { endpoint: '/ai-usage-records/timeline' },
    { endpoint: '/assistants/:id/stats' }
  ])
  const { ipcApi } = await import('@renderer/ipc')
  try {
    await ipcApi.request('navigation.focus_or_open_conversation', {
      target: { conversationType: 'assistant', conversationId: id },
      title
    })
  } catch {
    const { toast } = await import('@renderer/services/toast')
    toast.error('话题已保存，请从话题列表打开。')
  }
}

export function install(bridge: Bridge) {
  bridge.rpc('quick_assistant.hide', () => quick('hide'))
  bridge.rpc('quick_assistant.close', () => quick('close'))
  bridge.rpc('quick_assistant.set_pin', ({ isPinned }) => quick('pin', { pinned: isPinned }))

  if (document.documentElement.dataset.rsWindow === 'quick') {
    bridge.ready(async () => {
      const off = await listen('quick-shown', () => bridge.emit('quick_assistant.shown', undefined), {
        target: 'quick'
      })
      window.addEventListener('pagehide', off, { once: true })
    })
    return
  }

  let localQuick = false
  let conflicts: ShortcutPreferenceKey[] = []
  bridge.expose('shortcut', {
    onRegistrationConflict(callback: (value: Conflict) => void) {
      // The settings page may be opened long after the first registration attempt.
      for (const key of conflicts) callback({ key, hasConflict: true })
      return window.electron.ipcRenderer.on(IpcChannel.Shortcut_RegistrationConflict, (_event, value: Conflict) =>
        callback(value)
      )
    }
  })
  let revision = 0
  async function sync() {
    localQuick = false
    const requested = ++revision
    const next = await quick<Registrations>('sync')
    if (revision !== requested) return
    localQuick = !next.active.includes(shortcut) && !next.conflicts.includes(shortcut)
    for (const key of new Set([...conflicts, ...next.conflicts])) {
      const hasConflict = next.conflicts.includes(key)
      if (hasConflict !== conflicts.includes(key))
        bridge.channel(IpcChannel.Shortcut_RegistrationConflict, { key, hasConflict })
    }
    conflicts = next.conflicts
  }

  function local(event: KeyboardEvent) {
    if (
      !localQuick ||
      event.repeat ||
      event.isComposing ||
      event.keyCode === 229 ||
      event.defaultPrevented ||
      event.target !== document.activeElement ||
      document.activeElement?.closest('[id^="setting-shortcut-"]') ||
      !getPreference('feature.quick_assistant.enabled')
    )
      return
    const command = resolveCommandByKeybinding({
      binding: getShortcutBindingFromKeyboardEvent(event, 'darwin'),
      context: { platform: 'darwin', 'feature.quick_assistant.enabled': true },
      preferences: { 'quick_assistant.toggle': getPreference(shortcut) },
      platform: 'darwin',
      scope: 'main',
      canExecuteCommand: (id) => id === 'quick_assistant.toggle'
    })
    if (!command) return
    event.preventDefault()
    event.stopPropagation()
    void quick('toggle')
  }

  bridge.ready(async () => {
    const off = await listen<string>('desktop-action', ({ payload }) => {
      if (payload === 'quick') void quick('toggle')
    })
    const stop = await listen<{ id: string; title: string }>(
      'quick-saved',
      ({ payload }) => void openSaved(bridge, payload.id, payload.title),
      { target: 'main' }
    )
    await window.api.preference.subscribe([...keys])
    const unsubscribe = window.api.preference.onChanged((key) => {
      if (keys.some((name) => name === key)) void sync()
    })
    await sync()
    window.addEventListener('keydown', local, true)
    window.addEventListener(
      'pagehide',
      () => {
        unsubscribe()
        off()
        stop()
        window.removeEventListener('keydown', local, true)
      },
      { once: true }
    )
  })
}
