import { invoke } from '@tauri-apps/api/core'
import * as z from 'zod'

import { pythonRequestSchemas } from '@shared/ipc/schemas/python'

import { attachPython, type Output } from '../../src/python/runtime'
import type { Bridge } from '../contract'

const input = pythonRequestSchemas['python.execute'].input.extend({ id: z.string().min(1).optional() })

export function executePython(
  args: { code: string; context?: Record<string, unknown>; timeout?: number },
  id = crypto.getRandomValues(new Uint32Array(4)).join('-')
) {
  return invoke<Output>('python_execute', { id, args })
}

export function install(bridge: Bridge) {
  bridge.ready(attachPython)
  bridge.rpc('python.execute', (request) => {
    const { id, script, context, timeout } = input.parse(request)
    return executePython({ code: script, context, timeout }, id).catch((reason: unknown) => {
      // Rust returns scheduler failures as strings. Display them in the code block.
      if (typeof reason === 'string') return { text: reason, failed: true }
      throw reason
    })
  })
}
