// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest'

import { createBridge } from './runtime'

describe('2.3.5 renderer boundary', () => {
  it('preserves the original transport envelopes and a single execution per request', async () => {
    const { bridge } = createBridge()
    const operation = vi.fn(() => {
      throw new Error('busy')
    })
    bridge.rpc('test.failure', operation)
    expect(await window.api.ipcApi.request('test.failure')).toEqual({
      ok: false,
      error: { code: 'INTERNAL', message: 'busy' }
    })
    expect(operation).toHaveBeenCalledTimes(1)
    expect(await window.api.ipcApi.request('unregistered')).toMatchObject({
      ok: false,
      error: { code: 'ROUTE_NOT_FOUND' }
    })
    bridge.data(/^\/topics\/([^/]+)$/, (_, match) => ({ id: match[1] }))
    expect(await window.api.dataApi.request({ id: '1', method: 'GET', path: '/topics/a' })).toEqual({
      id: '1',
      status: 200,
      data: { id: 'a' }
    })
  })
  it('unsubscribes independently and runs services before rendering', async () => {
    const { bridge, start } = createBridge()
    const fn = vi.fn()
    const off = window.api.ipcApi.on('test', fn)
    const other = window.api.ipcApi.on('test', fn)
    bridge.ready(async () => bridge.emit('test', 'ready'))
    await start()
    expect(fn).toHaveBeenCalledTimes(2)
    off()
    bridge.emit('test', 'active')
    expect(fn).toHaveBeenCalledTimes(3)
    other()
    bridge.emit('test', 'after')
    expect(fn).toHaveBeenCalledTimes(3)
    expect(() => {
      bridge.expose('dataApi', {})
    }).toThrow()
  })
})
