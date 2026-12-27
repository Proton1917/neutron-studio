import { type ProDetails, ProDetailsSchema } from '@shared/data/types/message'

import { isActive, type Message } from '../../src/types'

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
