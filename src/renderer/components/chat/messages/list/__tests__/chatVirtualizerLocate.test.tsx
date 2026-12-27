import { act, renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest'

import { useChatVirtualizerRuntime } from '../chatVirtualizerRuntime'

afterEach(() => {
  vi.useRealTimers()
})

function advance(ms: number) {
  act(() => {
    vi.advanceTimersByTime(ms)
  })
}

function startLocate() {
  vi.useFakeTimers()
  const { result, rerender } = renderHook(
    (topicId: string) =>
      useChatVirtualizerRuntime({
        topicId,
        items: ['first', 'target'],
        getItemKey: (item) => item,
        renderItem: (item) => item,
        hasMoreTop: false,
        topReachOverscanItems: 4,
        bottomPadding: 0
      }),
    { initialProps: 'original-topic' }
  )
  const scroller = document.createElement('div')
  const content = document.createElement('div')
  const group = document.createElement('div')
  group.dataset.messageKey = 'target'
  content.append(group)
  scroller.append(content)
  document.body.append(scroller)
  onTestFinished(() => scroller.remove())
  result.current.scrollerRef.current = scroller
  result.current.contentRef.current = content
  Object.defineProperties(scroller, { clientHeight: { value: 400 }, scrollHeight: { value: 4000 } })
  const mount = (y: number) => {
    const row = document.createElement('div')
    row.id = 'message-tab-result'
    row.dataset.messageId = 'result'
    row.getBoundingClientRect = () => new DOMRect(0, y - scroller.scrollTop, 500, 90)
    group.replaceChildren(row)
    return row
  }
  const first = mount(1200)
  scroller.scrollTop = 1200
  act(() => result.current.scrollToElement(first))
  advance(48)
  first.remove()
  return { result, scroller, group, mount, rerender }
}

describe('locating a virtualized message', () => {
  it('tracks the same message after measurement replaces its node during a jump', () => {
    const { mount } = startLocate()
    advance(144)
    const target = mount(1013)
    advance(1000)
    expect(target.getBoundingClientRect().top).toBeCloseTo(0)
  })

  it.each(['wheel', 'topic', 'group'] as const)('does not reacquire a stale target after a %s change', (reason) => {
    const { result, scroller, group, mount, rerender } = startLocate()
    if (reason === 'wheel') {
      act(() => result.current.scrollerProps.onWheel(new WheelEvent('wheel', { deltaY: -50 })))
      scroller.scrollTop -= 50
    } else if (reason === 'topic') {
      rerender('next-topic')
    } else {
      group.dataset.messageKey = 'different'
    }
    const before = scroller.scrollTop
    mount(1013)
    advance(1000)
    expect(scroller.scrollTop).toBe(before)
  })
})
