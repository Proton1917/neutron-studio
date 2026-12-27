import { resolveCommandByKeybinding } from '@shared/utils/command'
import { getShortcutBindingFromKeyboardEvent } from '@shared/utils/shortcut'

import type { Bridge } from '../contract'
import { getPreference } from '../preferences'
import { installClipboard } from './clipboard'
import { fontSource, renderSvg } from './image'

function selectedMessage() {
  const selection = window.getSelection()
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return
  const common = selection.getRangeAt(0).commonAncestorContainer
  const parent = common instanceof Element ? common : common.parentElement
  const message = parent?.closest<HTMLElement>('[data-ui~="chat.message"][data-message-id]')
  if (!message || message.closest('[aria-hidden="true"],[inert],[data-topic-image-capture]')) return
  return message
}

export function install(bridge: Bridge) {
  installClipboard()
  bridge.expose('sharing', { fontSource, renderSvg })

  let scope: string | null = null
  let busy = false
  let pending: { id: string; finish: (accepted: boolean) => void } | undefined
  bridge.rpc('chat.screenshot.target', ({ scopeKey }) => {
    if (scope !== scopeKey) pending?.finish(false)
    scope = scopeKey
  })
  bridge.rpc('chat.screenshot.received', ({ deliveryId, accepted }) => {
    if (pending?.id === deliveryId) pending?.finish(accepted)
  })

  // The composer can attach one selected message. It never captures the desktop.
  async function attach() {
    const scopeKey = scope
    const message = selectedMessage()
    if (!scopeKey || !message) throw new Error('请先在当前对话中选中一条消息的文字。')
    if (busy) throw new Error('正在准备消息图片。')
    const original = message.dataset.messageId
    busy = true
    let imageUrl: string | undefined
    let timer: number | undefined
    try {
      const { exportService } = await import('@renderer/services/ExportService')
      const { dataUrlToBlob } = await import('@renderer/utils/image')
      const data = await exportService.captureScrollableAsDataUrl(
        {
          get current() {
            return scopeKey === scope && message.isConnected && original === message.dataset.messageId ? message : null
          }
        },
        '--chat-message-well-solid'
      )
      if (!data || scopeKey !== scope || !message.isConnected || original !== message.dataset.messageId) {
        throw new Error('选中的消息已变化，请重新选择。')
      }
      const blob = dataUrlToBlob(data)
      const deliveryId = crypto.randomUUID()
      imageUrl = URL.createObjectURL(blob)
      const accepted = await new Promise<boolean>((resolve, reject) => {
        pending = { id: deliveryId, finish: resolve }
        timer = window.setTimeout(() => reject(new Error('未收到输入框的图片回执。')), 10000)
        bridge.emit('chat.screenshot.attachment', {
          scopeKey,
          deliveryId,
          imageUrl,
          size: blob.size,
          text: '',
          name: '消息-' + Date.now() + '.png'
        })
      })
      if (!accepted) throw new Error('当前输入框无法接收图片。')
    } finally {
      if (imageUrl) URL.revokeObjectURL(imageUrl)
      window.clearTimeout(timer)
      pending = undefined
      busy = false
    }
  }
  bridge.rpc('chat.screenshot.capture', attach)

  function shortcut(event: KeyboardEvent) {
    if (
      !scope ||
      event.defaultPrevented ||
      event.isComposing ||
      event.repeat ||
      !getPreference('feature.screenshot.enabled')
    )
      return
    const command = resolveCommandByKeybinding({
      platform: 'darwin',
      scope: 'main',
      context: { platform: 'darwin', 'feature.screenshot.enabled': true },
      binding: getShortcutBindingFromKeyboardEvent(event, 'darwin'),
      preferences: { 'screenshot.capture': getPreference('shortcut.screenshot.capture') },
      canExecuteCommand: (id) => id === 'screenshot.capture'
    })
    if (!command) return
    event.preventDefault()
    void attach().catch(async (reason) => {
      const { toast } = await import('@renderer/services/toast')
      toast.error(reason instanceof Error ? reason.message : String(reason))
    })
  }
  window.addEventListener('keydown', shortcut)
  window.addEventListener(
    'pagehide',
    () => {
      window.removeEventListener('keydown', shortcut)
      pending?.finish(false)
      scope = null
    },
    { once: true }
  )
}
