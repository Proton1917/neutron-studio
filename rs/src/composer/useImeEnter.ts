import { type CompositionEvent, type KeyboardEvent, useRef } from 'react'

type Field = HTMLTextAreaElement | HTMLInputElement

export function useImeEnter(submit: () => void, update: (text: string) => void, requireMeta = false) {
  const composing = useRef<Field | null>(null)
  const committed = useRef<Field | null>(null)
  return {
    onCompositionStart(event: CompositionEvent<Field>) {
      composing.current = event.currentTarget
    },
    onCompositionEnd(event: CompositionEvent<Field>) {
      composing.current = null
      update(event.currentTarget.value)
      // WebKit can deliver the confirming Enter immediately after compositionend.
      committed.current = event.currentTarget
      setTimeout(() => {
        committed.current = null
      }, 0)
    },
    onKeyDown(event: KeyboardEvent<Field>) {
      if (event.key !== 'Enter' || event.shiftKey || (requireMeta && !event.metaKey)) return
      if (composing.current === event.currentTarget || event.nativeEvent.isComposing || event.keyCode === 229) return
      event.preventDefault()
      if (!event.repeat && committed.current !== event.currentTarget) submit()
    }
  }
}
