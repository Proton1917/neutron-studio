import { listen } from '@tauri-apps/api/event'

import { resolveCommandByKeybinding } from '@shared/utils/command'
import { getShortcutBindingFromKeyboardEvent } from '@shared/utils/shortcut'

import type { Bridge } from '../contract'
import { getPreference } from '../preferences'
import type * as QuickPanel from './panel'

export function install(bridge: Bridge) {
  let panel: typeof QuickPanel | undefined
  let opening = false
  async function toggle() {
    if (opening) return
    opening = true
    try {
      panel ??= await import('./panel')
      panel.toggle(bridge)
    } finally {
      opening = false
    }
  }

  function shortcut(event: KeyboardEvent) {
    if (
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
      preferences: { 'quick_assistant.toggle': getPreference('shortcut.quick_assistant.toggle') },
      platform: 'darwin',
      scope: 'main',
      canExecuteCommand: (id) => id === 'quick_assistant.toggle'
    })
    if (!command) return
    event.preventDefault()
    event.stopPropagation()
    void toggle()
  }

  bridge.rpc('quick_assistant.hide', () => panel?.hide())
  bridge.rpc('quick_assistant.close', () => panel?.close())
  bridge.rpc('quick_assistant.set_pin', ({ isPinned }) => panel?.pin(isPinned))
  bridge.ready(async () => {
    const off = await listen<string>('desktop-action', ({ payload }) => {
      if (payload === 'quick') void toggle()
    })
    window.addEventListener('keydown', shortcut, true)
    window.addEventListener(
      'pagehide',
      () => {
        off()
        window.removeEventListener('keydown', shortcut, true)
        panel?.close()
      },
      { once: true }
    )
  })
}
