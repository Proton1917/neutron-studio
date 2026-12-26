import { createContext, memo, type RefObject, use, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

import type { BranchRow } from '../library/branches'
import type { Message } from '../types'

export const AnchorHost = createContext<{
  host: HTMLDivElement | null
  viewport: RefObject<HTMLDivElement | null>
  showMessage(id: string, align: 'start'): void
} | null>(null)

function preview(message?: Message) {
  let text = ''
  for (const part of message?.segments ?? []) {
    if (part.kind !== 'text' || !/\S/.test(part.text)) continue
    if (text) text += '\n\n'
    text += part.text.slice(0, 240)
    if (text.length >= 240) return text.slice(0, 240)
  }
  return text
}

type Hint = { id: string; top: number }

// The user messages do not change when a new fragment of the reply arrives.
const Ticks = memo(
  function Ticks({ ids, hint }: { ids: string[]; hint: (value: Hint | null) => void }) {
    const { viewport, showMessage } = use(AnchorHost)!
    const list = useRef<HTMLDivElement>(null)
    const pinned = useRef(true)
    const [active, setActive] = useState(ids.length - 1)

    useLayoutEffect(() => {
      const strip = list.current!
      const chat = viewport.current!
      const questions = chat.querySelectorAll<HTMLElement>(
        '[data-message-id][data-role="user"]:not([data-awaiting-input])'
      )
      function readPosition() {
        let start = 0
        let end = questions.length
        if (chat.scrollHeight - chat.clientHeight - chat.scrollTop <= 2) start = end
        else {
          const line = chat.getBoundingClientRect().top + Math.min(120, chat.clientHeight / 4)
          while (start < end) {
            const mid = (start + end) >>> 1
            if (questions[mid].getBoundingClientRect().top <= line) start = mid + 1
            else end = mid
          }
        }
        setActive(Math.max(0, start - 1))
      }
      function resize() {
        if (pinned.current) strip.scrollTop = strip.scrollHeight
        readPosition()
      }
      resize()
      const observer = new ResizeObserver(resize)
      observer.observe(strip)
      chat.addEventListener('scroll', readPosition)
      return () => {
        chat.removeEventListener('scroll', readPosition)
        observer.disconnect()
      }
    }, [viewport, ids])

    function showHint(button: HTMLButtonElement, id: string) {
      hint({ id, top: button.offsetTop - list.current!.scrollTop + button.offsetHeight / 2 })
    }

    return (
      <div
        ref={list}
        className="rs-turns"
        onMouseLeave={() => hint(null)}
        onScroll={({ currentTarget }) => {
          pinned.current = currentTarget.scrollHeight - currentTarget.clientHeight - currentTarget.scrollTop <= 1
          const focused = document.activeElement
          if (
            focused instanceof HTMLButtonElement &&
            currentTarget.contains(focused) &&
            focused.matches(':focus-visible')
          ) {
            showHint(focused, focused.value)
          } else hint(null)
        }}
        onKeyDown={(event) => {
          if (event.metaKey || event.altKey || event.ctrlKey || event.shiftKey) return
          const button = event.target as HTMLButtonElement
          const next =
            event.key === 'ArrowUp'
              ? button.previousElementSibling
              : event.key === 'ArrowDown'
                ? button.nextElementSibling
                : event.key === 'Home'
                  ? event.currentTarget.firstElementChild
                  : event.key === 'End'
                    ? event.currentTarget.lastElementChild
                    : null
          if (next instanceof HTMLButtonElement) {
            event.preventDefault()
            next.focus()
          }
        }}>
        {ids.map((id, i) => (
          <button
            key={id}
            type="button"
            value={id}
            data-message-anchor-tick=""
            aria-label={`跳转到第 ${i + 1} 轮对话`}
            aria-current={active === i ? 'true' : undefined}
            tabIndex={active === i ? 0 : -1}
            onMouseEnter={(event) => showHint(event.currentTarget, id)}
            onFocus={(event) => showHint(event.currentTarget, id)}
            onBlur={() => hint(null)}
            onClick={() => showMessage(id, 'start')}
          />
        ))}
      </div>
    )
  },
  (before, after) => before.ids.length === after.ids.length && before.ids.every((id, i) => id === after.ids[i])
)

export function MessageAnchors({ rows }: { rows: readonly BranchRow[] }) {
  const target = use(AnchorHost)
  const [hint, setHint] = useState<Hint | null>(null)
  if (!target?.host || !rows.length) return null
  const ids = rows
    .filter(({ message }) => message.role === 'user' && !message.awaitingInput)
    .map((row) => row.message.id)
  if (!ids.length) return null
  const index = hint ? rows.findIndex((row) => row.message.id === hint.id) : -1
  const question = index >= 0 ? preview(rows[index].message) : ''
  const answer = index >= 0 && rows[index + 1]?.message.role === 'assistant' ? preview(rows[index + 1].message) : ''
  return createPortal(
    <nav className="rs-anchors" aria-label="对话轮次">
      <Ticks key={ids[0]} ids={ids} hint={setHint} />
      {hint && (question || answer) && (
        <div role="tooltip" style={{ top: `clamp(24px, ${hint.top}px, 100% - 24px)` }}>
          {question && <strong>{question}</strong>}
          {answer && <span>{answer}</span>}
        </div>
      )}
    </nav>,
    target.host
  )
}
