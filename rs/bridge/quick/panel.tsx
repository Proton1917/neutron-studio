import { X } from 'lucide-react'
import { useEffect, useState, useSyncExternalStore } from 'react'

import { Button } from '@cherrystudio/ui'
import { CommandKeyboardLayer } from '@renderer/components/command/CommandFocusScope'
import QuickAssistantView from '@renderer/components/quickAssistant/home/QuickAssistantView'
import { ipcApi } from '@renderer/ipc'
import { createPopup, type PopupInjectedProps } from '@renderer/services/popup'
import { toast } from '@renderer/services/toast'

import type { Bridge } from '../contract'

import './quick.css'

let pinned = false
let visible = false
let session: Promise<void> | undefined
let returnTo: Element | null = null
const listeners = new Set<() => void>()
function subscribe(notify: () => void) {
  listeners.add(notify)
  return () => {
    listeners.delete(notify)
  }
}

const controls = {
  setPinned: (isPinned: boolean) => {
    void ipcApi.request('quick_assistant.set_pin', { isPinned })
  },
  hide: () => {
    void ipcApi.request('quick_assistant.hide')
  },
  subscribeShown: (notify: () => void) => ipcApi.on('quick_assistant.shown', notify)
}

export function pin(value: boolean) {
  pinned = value
}

export function hide(restore = true) {
  if (!visible) return
  visible = false
  for (const notify of listeners) notify()
  if (restore && returnTo instanceof HTMLElement && returnTo.isConnected) returnTo.focus({ preventScroll: true })
  returnTo = null
}

export function close() {
  hide()
  pinned = false
  popup.hide()
}

export function toggle(bridge: Bridge) {
  if (visible) return hide()
  returnTo = document.activeElement
  visible = true
  // The popup service also resolves immediately if its host is still starting.
  session ??= popup.show({ bridge }).then(() => {
    session = undefined
    hide(false)
  })
  for (const notify of listeners) notify()
}

function saved(topicId: string, title: string) {
  close()
  void ipcApi
    .request('navigation.focus_or_open_conversation', {
      target: { conversationType: 'assistant', conversationId: topicId },
      title
    })
    .catch(() => toast.error('话题已保存，请从话题列表打开。'))
}

function QuickPanel({ open, bridge }: PopupInjectedProps<void> & { bridge: Bridge }) {
  const shown = useSyncExternalStore(subscribe, () => visible)
  const [host, setHost] = useState<HTMLElement | null>(null)
  const [focused, setFocused] = useState(false)
  const [saving, setSaving] = useState(false)
  useEffect(() => {
    if (!open || !shown || !host) return
    bridge.emit('quick_assistant.shown', undefined)
    function outside(event: Event) {
      const target = event.target
      if (pinned || (target instanceof Node && host?.contains(target))) return
      // Radix renders the language picker in a portal outside the panel.
      const popover = target instanceof Element && target.closest('[data-slot="popover-content"]')
      if (popover && popover.id && host) {
        for (const trigger of host.querySelectorAll('[aria-controls]')) {
          if (trigger.getAttribute('aria-controls') === popover.id) return
        }
      }
      hide(false)
    }
    document.addEventListener('pointerdown', outside, true)
    window.addEventListener('blur', outside)
    return () => {
      document.removeEventListener('pointerdown', outside, true)
      window.removeEventListener('blur', outside)
    }
  }, [open, shown, host, bridge])
  if (!open) return null
  return (
    <section
      ref={setHost}
      className="rs-quick"
      role="dialog"
      aria-label="快捷助手"
      hidden={!shown}
      inert={!shown}
      onFocus={() => setFocused(true)}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setFocused(false)
      }}>
      <header>
        <span>快捷助手 · 临时会话</span>
        <Button
          size="icon-sm"
          variant="ghost"
          aria-label="结束临时会话"
          title="结束临时会话"
          disabled={saving}
          onClick={close}>
          <X size={15} />
        </Button>
      </header>
      <CommandKeyboardLayer active={shown && focused} element={host}>
        <QuickAssistantView windowControls={controls} onSaved={saved} onSavingChange={setSaving} />
      </CommandKeyboardLayer>
    </section>
  )
}

const popup = createPopup<{ bridge: Bridge }, void>(QuickPanel)
