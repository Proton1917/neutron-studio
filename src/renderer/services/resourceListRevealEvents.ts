import { EVENT_NAMES, EventEmitter } from '@renderer/services/EventService'

export type ResourceListRevealSource = 'agents' | 'assistants'

export type ResourceListRevealPayload = {
  source: ResourceListRevealSource
  tabId: string
}

const pendingReveals = new Map<string, () => void>()

export function cancelResourceListReveal(tabId: string) {
  pendingReveals.get(tabId)?.()
  pendingReveals.delete(tabId)
}

export function emitResourceListReveal(payload: ResourceListRevealPayload) {
  cancelResourceListReveal(payload.tabId)
  const emit = () => {
    pendingReveals.delete(payload.tabId)
    void EventEmitter.emit(EVENT_NAMES.REVEAL_ACTIVE_RESOURCE_LIST, payload)
  }

  if (typeof window === 'undefined') {
    emit()
    return
  }

  if (window.requestAnimationFrame) {
    const frame = window.requestAnimationFrame(emit)
    pendingReveals.set(payload.tabId, () => window.cancelAnimationFrame(frame))
    return
  }

  const timer = window.setTimeout(emit, 0)
  pendingReveals.set(payload.tabId, () => window.clearTimeout(timer))
}
