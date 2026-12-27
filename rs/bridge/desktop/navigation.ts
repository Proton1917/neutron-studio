import { invoke } from '@tauri-apps/api/core'

import type { ConversationDraft, ConversationNavigationTarget } from '@shared/types/navigation'

import type { Bridge } from '../contract'

interface Conversation {
  target: ConversationNavigationTarget
  title: string
  draft?: ConversationDraft
  messageId?: string | null
}

let active: (id: string) => Promise<boolean> = async () => false

export function isConversationActive(conversationId: string): Promise<boolean> {
  return active(conversationId)
}

export function allowedRoute(value: string) {
  if (!value.startsWith('/') || value.startsWith('//') || value.includes('\\')) return false
  const pathname = value.split(/[?#]/)[0]
  if (pathname.split('/').some((part) => part === '..' || part === '.' || part.includes('%'))) return false
  if (/^\/settings\/(?:about|cherryin|local-agents|skills|agents)(?:\/|$)/.test(pathname)) return false
  return (
    /^\/(?:settings|(?:app\/)?(?:chat|translate|paintings|knowledge|files))(?:\/|$)/.test(pathname) ||
    pathname === '/app'
  )
}

export function installNavigation(bridge: Bridge) {
  let ready = false
  let id = 0
  let initial: { kind: 'navigation'; to: string; requestId: number } | null = null
  let handedOff: number | undefined
  const pending = new Map<string, (owns: boolean) => void>()
  const requests = new Map<string, { messageId?: string | null; task: Promise<void> }>()

  function open(to: string) {
    if (!allowedRoute(to)) return
    if (ready) bridge.emit('navigation.open_route_requested', { to })
    else initial = { kind: 'navigation', to, requestId: ++id }
  }

  function ask(event: string, input: object, timeout: number) {
    return new Promise<boolean | null>((resolve, reject) => {
      const requestId = 'desktop-' + ++id
      const timer = setTimeout(() => {
        pending.delete(requestId)
        resolve(null)
      }, timeout)
      pending.set(requestId, (owns) => {
        clearTimeout(timer)
        pending.delete(requestId)
        resolve(owns)
      })
      try {
        bridge.emit(event, { ...input, requestId })
      } catch (error) {
        clearTimeout(timer)
        pending.delete(requestId)
        reject(error)
      }
    })
  }

  active = async (conversationId) => {
    const focused = () => invoke<boolean>('desktop_window', { action: { kind: 'isFocused' } })
    if (!(await focused())) return false
    const target: ConversationNavigationTarget = { conversationId, conversationType: 'assistant' }
    const owns = await ask('navigation.conversation_ownership_requested', { target, activeOnly: true }, 200)
    return owns === true && (await focused())
  }

  async function deliver(input: Conversation) {
    // RS has one full-chrome owner. Wait for its actual open result before releasing the next request.
    const opened = await ask('navigation.conversation_focus_or_open_requested', input, 5000)
    if (!opened) throw new Error(opened === null ? '打开对话超时。' : '无法打开该对话。')
  }

  bridge.rpc('window.get_init_data', () => {
    handedOff = initial?.requestId
    return initial
  })
  bridge.rpc('navigation.ack_open_route', ({ requestId }) => {
    if (initial?.requestId === requestId) initial = null
  })
  bridge.rpc('navigation.protocol_dispatch_ready', () => {
    ready = true
    if (initial && handedOff !== initial.requestId) {
      open(initial.to)
      initial = null
    }
  })
  bridge.rpc('navigation.open_route_in_main', ({ path }) => open(path))
  bridge.rpc('navigation.report_conversation_ownership', ({ requestId, ownsTarget }) => {
    pending.get(requestId)?.(ownsTarget)
  })
  bridge.rpc('navigation.focus_or_open_conversation', (input: Conversation) => {
    const { conversationType, conversationId } = input.target
    if (conversationType !== 'assistant' || !conversationId) throw new Error('仅支持打开助手对话。')
    const previous = requests.get(conversationId)
    if (previous && !input.draft && previous.messageId === input.messageId) return previous.task
    const execute = () => deliver(input)
    const task = (previous ? previous.task.then(execute, execute) : execute()).finally(() => {
      if (requests.get(conversationId)?.task === task) requests.delete(conversationId)
    })
    requests.set(conversationId, { task, messageId: input.messageId })
    return task
  })
  return open
}
