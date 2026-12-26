import { invoke } from '@tauri-apps/api/core'

import { isActive, type Message } from './types'

type Append = Pick<Message, 'id' | 'topicId' | 'attemptId' | 'sequence' | 'revision'> & {
  previous: number
  delta: string
}
export type AnswerFrame = Message | Append

export function later(a: Message, b?: Message): Message {
  if (!b) return a
  return b.revision > a.revision || (b.revision === a.revision && b.sequence > a.sequence) ? b : a
}

/** Subscribe before fetching a topic. Only active replies live here, independently of the selected branch. */
export class AnswerFeed {
  private active = new Map<string, Message>()

  current(row: Message): Message {
    return later(row, this.active.get(row.id))
  }

  receive(frame: AnswerFrame): Message | undefined {
    const old = this.active.get(frame.id)
    if (!('delta' in frame)) {
      if (this.current(frame) !== frame) return
      if (isActive(frame)) this.active.set(frame.id, frame)
      else this.active.delete(frame.id)
      return frame
    }
    if (old && frame.sequence <= old.sequence) return
    const part = old?.segments.at(-1)
    if (
      !old ||
      frame.attemptId !== old.attemptId ||
      frame.previous !== old.sequence ||
      !part ||
      (part.kind !== 'text' && part.kind !== 'thinking')
    ) {
      // Never paste across a dropped frame. The next native event restores the whole answer.
      void invoke('resync_answer', { messageId: frame.id }).catch(() => undefined)
      return
    }
    const segments = old.segments.slice()
    segments[segments.length - 1] = { ...part, text: part.text + frame.delta }
    const next = { ...old, revision: frame.revision, sequence: frame.sequence, segments }
    this.active.set(frame.id, next)
    return next
  }
}
