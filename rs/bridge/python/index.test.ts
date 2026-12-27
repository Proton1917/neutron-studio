import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { createBridge } from '../runtime'
import { install } from './index'
import { pyodideService } from './PyodideService'

describe('renderer Python IPC', () => {
  beforeEach(() => {
    vi.stubGlobal('window', Object.assign(new EventTarget(), { crypto }))
    vi.stubGlobal('location', new URL('tauri://localhost/index.html'))
  })
  afterEach(() => {
    window.dispatchEvent(new Event('pagehide'))
    clearMocks()
    vi.unstubAllGlobals()
  })

  it('attaches the Rust scheduler and preserves code, nested bindings, millisecond deadline and PNG result', async () => {
    const { bridge, start } = createBridge()
    const commands: string[] = []
    const output = { text: '求和 21', image: 'data:image/png;base64,iVBORw0KGgo=', failed: false }
    const context = { values: [1, { n: null }] }
    mockIPC((cmd, payload) => {
      commands.push(cmd)
      if (cmd === 'python_attach') {
        expect(payload).toMatchObject({ channel: { onmessage: expect.any(Function) } })
        return
      }
      expect(payload).toMatchObject({
        id: expect.any(String),
        args: { code: 'print(values)', context, timeout: 3_600_000 }
      })
      return output
    })
    install(bridge)
    await start()
    await expect(pyodideService.runScript('print(values)', context, 3_600_000)).resolves.toEqual(output)
    expect(commands).toEqual(['python_attach', 'python_execute'])
  })

  it('cancels only the selected request and can run another block after a cancellation', async () => {
    const { bridge } = createBridge()
    install(bridge)
    const submitted: string[] = []
    const cancelled: string[] = []
    const pending = Promise.withResolvers<never>()
    mockIPC((cmd, payload) => {
      const { id, args } = payload as { id: string; args: { code: string; timeout: number } }
      if (cmd === 'python_cancel') {
        cancelled.push(id)
        pending.reject('Python 执行已取消')
        return
      }
      expect(args.timeout).toBe(60_000)
      submitted.push(id)
      return args.code === 'while True: pass' ? pending.promise : { text: '42', failed: false }
    })
    const first = pyodideService.runScript('while True: pass')
    const other = pyodideService.runScript('6 * 7')
    await first.cancel()
    await expect(first).resolves.toEqual({ text: 'Python 执行已取消', failed: true })
    await expect(other).resolves.toMatchObject({ text: '42' })
    await expect(pyodideService.runScript('7 * 6')).resolves.toMatchObject({ text: '42' })
    expect(new Set(submitted).size).toBe(3)
    expect(cancelled).toEqual([submitted[0]])
  })

  it('rejects invalid manual deadlines before dispatch', async () => {
    const { bridge } = createBridge()
    install(bridge)
    const command = vi.fn()
    mockIPC(command)
    await expect(pyodideService.runScript('1', {}, 3_600_001)).rejects.toThrow()
    expect(command).not.toHaveBeenCalled()
  })
})
