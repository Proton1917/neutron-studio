import { act, renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { useCloseBeforeAction } from '../useCloseBeforeAction'

afterEach(() => {
  vi.restoreAllMocks()
})

describe('useCloseBeforeAction', () => {
  it('closes synchronously and runs the action on the next frame after unmount', () => {
    let frameCallback: FrameRequestCallback | undefined
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
      frameCallback = callback
      return 1
    })
    const onOpenChange = vi.fn()
    const action = vi.fn()
    const { result, unmount } = renderHook(() => useCloseBeforeAction(onOpenChange))

    act(() => result.current(action))

    expect(onOpenChange).toHaveBeenCalledWith(false)
    expect(action).not.toHaveBeenCalled()

    unmount()
    frameCallback?.(0)

    expect(action).toHaveBeenCalledOnce()
  })

  it('completes a menu action after closing when WebKit has suspended painting', async () => {
    vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
    const steps: string[] = []
    const { result } = renderHook(() =>
      useCloseBeforeAction(() => {
        steps.push('closed')
      })
    )
    act(() => result.current(() => steps.push('renamed')))
    expect(steps).toEqual(['closed'])
    await new Promise((resolve) => window.setTimeout(resolve, 0))
    expect(steps).toEqual(['closed', 'renamed'])
  })

  it('keeps independently selected actions scheduled', () => {
    const frameCallbacks: FrameRequestCallback[] = []
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
      frameCallbacks.push(callback)
      return frameCallbacks.length
    })
    const firstAction = vi.fn()
    const secondAction = vi.fn()
    const { result } = renderHook(() => useCloseBeforeAction(vi.fn()))

    act(() => {
      result.current(firstAction)
      result.current(secondAction)
    })

    frameCallbacks[0]?.(0)
    frameCallbacks[1]?.(0)
    expect(firstAction).toHaveBeenCalledOnce()
    expect(secondAction).toHaveBeenCalledOnce()
  })
})
