import { ipcApi } from '@renderer/ipc'
import { IpcChannel } from '@shared/IpcChannel'
import { PYTHON_DEFAULT_TIMEOUT_MS, type PythonExecutionRequest, type PythonExecutionResponse } from '@shared/python'

export const pyodideService = {
  runScript(script: string, context: Record<string, unknown> = {}, timeout = PYTHON_DEFAULT_TIMEOUT_MS) {
    return ipcApi.request('python.execute', { script, context, timeout })
  }
}

// 同一窗口只接收 Rust 已选中的任务，Worker 在正常完成后复用。
if (typeof window !== 'undefined' && window.electron?.ipcRenderer) {
  const ipc = window.electron.ipcRenderer
  let worker: Worker | undefined
  let currentId: string | undefined

  const terminate = () => {
    worker?.terminate()
    worker = undefined
    currentId = undefined
  }
  ipc.on(IpcChannel.Python_ExecutionCancel, (_, id?: string) => {
    if (id === undefined || id === currentId) terminate()
  })
  ipc.on(IpcChannel.Python_ExecutionRequest, (_, { id, script, context }: PythonExecutionRequest) => {
    currentId = id
    const respond = (response: PythonExecutionResponse) => {
      if (id !== currentId || response.id !== id) return
      if ('error' in response) terminate()
      else currentId = undefined
      ipc.send(IpcChannel.Python_ExecutionResponse, response)
    }
    try {
      worker ??= new Worker(new URL('../workers/pyodide.worker.ts', import.meta.url), { type: 'module' })
      worker.onmessage = ({ data }) => respond(data)
      worker.onerror = (event) => respond({ id, error: event.message || 'Python worker failed' })
      worker.onmessageerror = () => respond({ id, error: 'Cannot read Python worker response' })
      worker.postMessage({ id, python: script, context })
    } catch (error) {
      respond({ id, error: error instanceof Error ? error.message : String(error) })
    }
  })
}
