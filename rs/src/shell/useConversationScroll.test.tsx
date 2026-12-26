// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import { useLayoutEffect } from 'react'
import { afterEach, expect, test, vi } from 'vitest'

import { useConversationScroll } from './useConversationScroll'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

function conversation() {
  let resize: () => void
  vi.stubGlobal(
    'ResizeObserver',
    class {
      constructor(callback: () => void) {
        resize = callback
      }
      observe() {}
      disconnect() {}
    }
  )
  let height = 788
  let top = 0
  function View({ thinking }: { thinking: boolean }) {
    const chat = useConversationScroll('math')
    useLayoutEffect(() => {
      // jsdom has no layout. WebKit clamps the scroll offset as content shrinks.
      Object.defineProperties(chat.viewport.current!, {
        clientHeight: { value: 573 },
        scrollHeight: { get: () => height },
        scrollTop: {
          get: () => top,
          set: (value) => {
            top = Math.min(value, height - 573)
          }
        }
      })
      chat.scrollToBottom()
    }, [])
    return (
      <>
        <div ref={chat.viewport} role="region" onScroll={chat.onScroll}>
          <div ref={chat.content}>
            {thinking ? (
              <div key="live">正在思考</div>
            ) : (
              <>
                <div key="done">思考过程</div>
                <p>已核对上一轮工具结果和正文。</p>
              </>
            )}
          </div>
        </div>
        {chat.showJump && <button onClick={chat.scrollToBottom}>回到最新消息</button>}
      </>
    )
  }
  const view = render(<View thinking />)
  const node = screen.getByRole('region')
  return {
    node,
    async answer() {
      // Removing the live preview clips the offset before the replacement text mounts.
      top = Math.min(top, 162)
      height = 810
      await act(async () => {
        view.rerender(<View thinking={false} />)
      })
      fireEvent.scroll(node)
      act(() => resize())
      height = 784
      act(() => resize())
    },
    grow() {
      height += 100
      fireEvent.scroll(node)
      act(() => resize())
    }
  }
}

test('思考预览和正文同一帧替换时，WebKit 临时缩短滚动范围仍跟到正文底部', async () => {
  const chat = conversation()
  await chat.answer()
  expect(chat.node.scrollTop).toBe(211)
  expect(screen.queryByRole('button')).toBeNull()
})

test('用户上滚时保留阅读位置，按回到底部后恢复跟随', async () => {
  const chat = conversation()
  chat.node.scrollTop = 60
  fireEvent.scroll(chat.node)
  await chat.answer()
  expect(chat.node.scrollTop).toBe(60)
  fireEvent.click(screen.getByRole('button', { name: '回到最新消息' }))
  chat.grow()
  expect(chat.node.scrollTop).toBe(311)
})

test('同一帧内用户滚轮上滑，正文先于 scroll 事件到达时仍保留用户位置', async () => {
  const chat = conversation()
  fireEvent.wheel(chat.node, { deltaY: -100 })
  chat.node.scrollTop = 20
  await chat.answer()
  expect(chat.node.scrollTop).toBe(20)
  expect(screen.getByRole('button', { name: '回到最新消息' })).toBeTruthy()
})

test('缩放后的不足一像素偏差不会把旧滚动事件误判成用户上滚', () => {
  const chat = conversation()
  chat.node.scrollTop -= 0.5
  chat.grow()
  expect(chat.node.scrollTop).toBe(315)
})

test('手动滚回底部也恢复跟随，后续思考收起不会再次失跟', async () => {
  const chat = conversation()
  fireEvent.wheel(chat.node, { deltaY: -100 })
  chat.node.scrollTop = 40
  fireEvent.scroll(chat.node)
  chat.node.scrollTop = chat.node.scrollHeight
  fireEvent.scroll(chat.node)
  await chat.answer()
  expect(chat.node.scrollTop).toBe(211)
})
