import { uuid } from '@renderer/utils/uuid'
import { IpcChannel } from '@shared/IpcChannel'
import { PYTHON_DEFAULT_TIMEOUT_MS, type PythonExecutionRequest, type PythonExecutionResponse } from '@shared/python'

export interface PyodideExecutionResult {
  text: string
  image?: string
  failed?: boolean
}

interface Job {
  start: () => void
  reject: (error: Error) => void
}

class PyodideService {
  private worker?: Worker
  private active?: string
  private jobs = new Map<string, Job>()

  // 同一解释器的标准输出和包加载器由所有脚本共用，每次只交给它一个任务。
  private dispatch() {
    if (this.active) return
    const next = this.jobs.entries().next()
    if (next.done) return
    const [id, job] = next.value
    this.active = id
    try {
      job.start()
    } catch (error) {
      this.cancel(id, error instanceof Error ? error : new Error(String(error)))
    }
  }

  cancel(id: string, reason = new Error('Python execution cancelled')) {
    if (id === this.active) {
      this.worker?.terminate()
      this.worker = undefined
    }
    this.jobs.get(id)?.reject(reason)
  }

  async runScript(
    script: string,
    context: Record<string, unknown> = {},
    timeout = PYTHON_DEFAULT_TIMEOUT_MS,
    id = uuid()
  ): Promise<PyodideExecutionResult> {
    const { promise, resolve, reject } = Promise.withResolvers<PyodideExecutionResult>()
    const timer = setTimeout(
      () => this.cancel(id, new Error(`Python execution timed out after ${timeout} ms`)),
      timeout
    )
    this.jobs.set(id, {
      reject,
      start: () => {
        this.worker ??= new Worker(new URL('../workers/pyodide.worker.ts', import.meta.url), { type: 'module' })
        const worker = this.worker
        worker.onmessage = ({ data }) => {
          if (data.id !== id) return
          if (data.error) this.cancel(id, new Error(data.error))
          else resolve(data.output)
        }
        worker.onerror = (event) => this.cancel(id, new Error(event.message || 'Python worker failed'))
        worker.onmessageerror = () => this.cancel(id, new Error('Cannot read Python worker response'))
        worker.postMessage({ id, python: script, context })
      }
    })
    this.dispatch()
    try {
      return await promise
    } finally {
      clearTimeout(timer)
      this.jobs.delete(id)
      if (this.active === id) this.active = undefined
      this.dispatch()
    }
  }
}

export const pyodideService = new PyodideService()

if (typeof window !== 'undefined' && window.electron?.ipcRenderer) {
  const ipc = window.electron.ipcRenderer
  ipc.on(IpcChannel.Python_ExecutionCancel, (_, id: string) => pyodideService.cancel(id))
  ipc.on(IpcChannel.Python_ExecutionRequest, async (_, { id, script, context, timeout }: PythonExecutionRequest) => {
    let response: PythonExecutionResponse
    try {
      const { text, failed } = await pyodideService.runScript(script, context, timeout, id)
      response = failed ? { id, error: text } : { id, result: text }
    } catch (error) {
      response = { id, error: error instanceof Error ? error.message : String(error) }
    }
    ipc.send(IpcChannel.Python_ExecutionResponse, response)
  })
}
