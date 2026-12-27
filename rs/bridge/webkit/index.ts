import type { Bridge } from '../contract'

import './webkit.css'

export const install: (bridge: Bridge) => void = () => {
  // The first versions of WebKit on macOS 14 lack the route parser and deferred promises.
  URL.parse ??= (input, base) => {
    try {
      return new URL(input, base)
    } catch {
      return null
    }
  }
  Promise.withResolvers ??= function <T>(this: PromiseConstructor) {
    let resolve!: (value: T | PromiseLike<T>) => void
    let reject!: (reason?: unknown) => void
    const promise = new this<T>((fulfill, fail) => {
      resolve = fulfill
      reject = fail
    })
    return { promise, resolve, reject }
  }
  Map.groupBy ??= <K, T>(items: Iterable<T>, keyFor: (item: T, index: number) => K) => {
    const groups = new Map<K, T[]>()
    let index = 0
    for (const item of items) {
      const key = keyFor(item, index++)
      const group = groups.get(key)
      if (group) group.push(item)
      else groups.set(key, [item])
    }
    return groups
  }

  // Let the composer warm its editor before the first keystroke on WebKit without idle callbacks.
  if (!window.requestIdleCallback) {
    window.requestIdleCallback = (callback, options) => {
      const timeout = options?.timeout ?? Infinity
      const start = performance.now()
      return window.setTimeout(
        () => {
          const now = performance.now()
          const didTimeout = now - start >= timeout
          callback({ didTimeout, timeRemaining: () => (didTimeout ? 0 : Math.max(0, now + 8 - performance.now())) })
        },
        Math.min(32, timeout)
      )
    }
    window.cancelIdleCallback = (id) => window.clearTimeout(id)
  }
}
