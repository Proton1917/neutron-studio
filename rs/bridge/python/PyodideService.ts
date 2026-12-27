import { invoke } from '@tauri-apps/api/core'

import { ipcApi } from '@renderer/ipc'
import { PYTHON_DEFAULT_TIMEOUT_MS } from '@shared/python'

export const pyodideService = {
  runScript(script: string, context: Record<string, unknown> = {}, timeout = PYTHON_DEFAULT_TIMEOUT_MS) {
    const id = crypto.getRandomValues(new Uint32Array(4)).join('-')
    const request = { script, context, timeout, id }
    return Object.assign(ipcApi.request('python.execute', request), {
      cancel: () => invoke<void>('python_cancel', { id })
    })
  }
}
