import { useCallback, useLayoutEffect, useRef, useState } from 'react'

export function useConversationScroll(topicId: string | null) {
  const viewport = useRef<HTMLDivElement>(null)
  const content = useRef<HTMLDivElement>(null)
  const pending = useRef<string | null>(null)
  const located = useRef<{ target: HTMLElement; width: number; align: ScrollLogicalPosition } | null>(null)
  const attached = useRef(true)
  const automaticTop = useRef<number | null>(null)
  const [showJump, setShowJump] = useState(false)

  const onScroll = useCallback(() => {
    const node = viewport.current!
    // WebKit may deliver our last scroll event after the next chunk grows the document.
    if (automaticTop.current !== null && Math.abs(node.scrollTop - automaticTop.current) <= 1) return
    if (located.current?.width === node.clientWidth) located.current = null
    attached.current = node.scrollHeight - node.scrollTop - node.clientHeight <= 16
    automaticTop.current = attached.current ? node.scrollTop : null
    setShowJump(!attached.current)
  }, [])

  const scrollToBottom = useCallback(() => {
    const node = viewport.current!
    attached.current = true
    located.current = null
    setShowJump(false)
    node.scrollTop = node.scrollHeight
    automaticTop.current = node.scrollTop
  }, [])

  const reveal = useCallback(
    (target: HTMLElement, align: ScrollLogicalPosition) => {
      const node = viewport.current!
      automaticTop.current = null
      target.scrollIntoView({ block: target.offsetHeight > node.clientHeight ? 'start' : align })
      onScroll()
      automaticTop.current = node.scrollTop
      located.current = { target, width: node.clientWidth, align }
    },
    [onScroll]
  )

  // A search result can be selected before React commits the matching branch.
  const showMessage = useCallback(
    (id: string, align: ScrollLogicalPosition = 'center') => {
      const target = content.current!.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(id)}"]`)
      pending.current = target ? null : id
      if (!target) return
      reveal(target, align)
      if (!document.hidden && !matchMedia('(prefers-reduced-motion: reduce)').matches) {
        target.animate([{ backgroundColor: 'var(--highlight)' }, { backgroundColor: 'transparent' }], 1200)
      }
    },
    [reveal]
  )

  useLayoutEffect(() => {
    scrollToBottom()
    const node = viewport.current!
    const input = new AbortController()
    const options = { signal: input.signal, passive: true }
    let inputFrame = 0
    const protectReading = () => {
      if (!inputFrame)
        inputFrame = requestAnimationFrame(() => {
          inputFrame = 0
        })
    }
    const clearInput = () => {
      if (inputFrame) cancelAnimationFrame(inputFrame)
      inputFrame = 0
    }
    node.addEventListener('scroll', clearInput, options)
    node.addEventListener(
      'wheel',
      (event) => {
        if (event.deltaY < 0) protectReading()
      },
      options
    )
    node.addEventListener(
      'keydown',
      (event) => {
        if (['ArrowUp', 'PageUp', 'Home'].includes(event.key) || (event.shiftKey && event.key === ' ')) protectReading()
      },
      options
    )
    node.addEventListener(
      'pointerdown',
      (event) => {
        if (event.target === node) protectReading()
      },
      options
    )

    // WebKit clamps scrollTop when React removes a live preview, before inserting its
    // replacement. The resulting scroll event arrives before ResizeObserver.
    const replacements = new MutationObserver((records) => {
      if (!attached.current || !records.some((record) => record.removedNodes.length)) return
      if (automaticTop.current === null || node.scrollTop >= automaticTop.current - 1) return
      if (inputFrame) onScroll()
      else scrollToBottom()
    })
    replacements.observe(content.current!, { childList: true, subtree: true })
    const observer = new ResizeObserver(() => {
      const hit = located.current
      if (hit?.target.isConnected && hit.width !== node.clientWidth) reveal(hit.target, hit.align)
      else if (attached.current) scrollToBottom()
      else onScroll()
    })
    observer.observe(node)
    observer.observe(content.current!)
    return () => {
      input.abort()
      clearInput()
      replacements.disconnect()
      observer.disconnect()
    }
  }, [topicId, scrollToBottom, onScroll, reveal])

  useLayoutEffect(() => {
    if (pending.current !== null) showMessage(pending.current)
  })

  return { viewport, content, onScroll, showJump, scrollToBottom, showMessage }
}
