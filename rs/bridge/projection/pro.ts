import { type ProDetails, ProDetailsSchema, ThinkingTokenCountSchema } from '@shared/data/types/message'

import { isActive, type Message } from '../../src/types'

export function proThinkingTokens(pro: Message['pro']) {
  // A saved summary can outlive the route checkpoint and its individual receipts.
  if (!pro || typeof pro !== 'object' || !('thinkingTokens' in pro)) return
  return ThinkingTokenCountSchema.safeParse(pro.thinkingTokens).data
}

export function toProDetails(message: Message): ProDetails | undefined {
  if (message.role !== 'assistant' || !message.pro) return undefined
  const details = ProDetailsSchema.safeParse(message.pro).data
  if (details && !isActive(message)) {
    for (const route of details.routes) {
      if (route.status === 'running' || route.status === 'waiting') route.status = 'stopped'
    }
  }
  return details
}
