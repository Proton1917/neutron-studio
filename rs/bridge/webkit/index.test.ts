// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

import { parseAppRouteUrl } from '@renderer/utils/appRouteUrl'
import { SingleFlight } from '@shared/utils/async/SingleFlight'

import type { Bridge } from '../contract'
import { install } from './index'

beforeEach(() => {
  vi.stubGlobal('requestIdleCallback', undefined)
  vi.stubGlobal('cancelIdleCallback', undefined)
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

it('opens relative conversation routes on older WebKit and rejects external or invalid URLs', () => {
  const LegacyURL = class extends URL {}
  Object.defineProperty(LegacyURL, 'parse', { value: undefined, writable: true })
  vi.stubGlobal('URL', LegacyURL)
  install({} as Bridge)
  expect(parseAppRouteUrl('/app/chat?topic=1')?.searchParams.get('topic')).toBe('1')
  expect(parseAppRouteUrl('//example.org/app/chat')).toBeNull()
  expect(parseAppRouteUrl('https://[')).toBeNull()
})

it('shares the in-flight request and allows retry after a failed load without Promise.withResolvers', async () => {
  const LegacyPromise = class extends Promise<unknown> {}
  vi.stubGlobal('Promise', Object.defineProperty(LegacyPromise, 'withResolvers', { value: undefined, writable: true }))
  install({} as Bridge)
  const task = new SingleFlight<number>()
  const first = task.run(() => Promise.reject(new Error('offline')))
  expect(task.run(() => 8)).toBe(first)
  await expect(first).rejects.toThrow('offline')
  await expect(task.run(() => 9)).resolves.toBe(9)
})

it('keeps profile outputs ordered inside each date group on WebKit without Map.groupBy', () => {
  const LegacyMap = class extends Map {}
  vi.stubGlobal('Map', Object.defineProperty(LegacyMap, 'groupBy', { value: undefined, writable: true }))
  install({} as Bridge)
  const days = ['today', 'week', 'today']
  const groups = Map.groupBy(['a', 'b', 'c'], (_, index) => days[index])
  expect(groups.get('today')).toEqual(['a', 'c'])
  expect(groups.get('week')).toEqual(['b'])
})

it('cancels deferred editor warmup when the composer is replaced', () => {
  vi.useFakeTimers()
  install({} as Bridge)
  const loaded: string[] = []
  const id = window.requestIdleCallback(() => loaded.push('old'))
  window.cancelIdleCallback(id)
  window.requestIdleCallback(() => loaded.push('new'))
  expect(loaded).toEqual([])
  vi.runAllTimers()
  expect(loaded).toEqual(['new'])
})
