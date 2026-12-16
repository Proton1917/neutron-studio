import { randomUUID } from 'node:crypto'

import { application } from '@application'
import { BaseService, DependsOn, Injectable, Phase, ServicePhase } from '@main/core/lifecycle'
import { WindowType } from '@main/core/window/types'
import { IpcChannel } from '@shared/IpcChannel'
import { PYTHON_IPC_GRACE_MS, type PythonExecutionRequest, type PythonExecutionResponse } from '@shared/python'

@Injectable('PythonService')
@ServicePhase(Phase.WhenReady)
@DependsOn(['WindowManager'])
export class PythonService extends BaseService {
  private pending = new Map<
    string,
    { senderId: number; finish: (response: PythonExecutionResponse) => void; cancel: (reason: Error) => void }
  >()

  protected async onInit() {
    this.ipcOn(IpcChannel.Python_ExecutionResponse, (event, response: PythonExecutionResponse) => {
      const request = this.pending.get(response.id)
      if (request?.senderId === event.sender.id) request.finish(response)
    })
  }

  protected async onStop() {
    for (const request of this.pending.values()) request.cancel(new Error('Python service stopped'))
  }

  public async executeScript(
    script: string,
    context: Record<string, unknown>,
    timeout: number,
    signal: AbortSignal
  ): Promise<string> {
    signal.throwIfAborted()
    const window = application.get('WindowManager').getWindowsByType(WindowType.Main)[0]
    if (!window) throw new Error('Main window not found')
    const target = window.webContents
    const id = randomUUID()
    const { promise, resolve, reject } = Promise.withResolvers<string>()
    const cancel = (reason: Error) => {
      reject(reason)
      if (!target.isDestroyed()) target.send(IpcChannel.Python_ExecutionCancel, id)
    }
    const abort = () => cancel(signal.reason)
    const closed = () => reject(new Error('Python execution window closed'))
    const timer = setTimeout(() => cancel(new Error('Python execution timed out')), timeout + PYTHON_IPC_GRACE_MS)
    this.pending.set(id, {
      senderId: target.id,
      finish: ({ result, error }) => (error ? reject(new Error(error)) : resolve(result ?? '')),
      cancel
    })
    signal.addEventListener('abort', abort, { once: true })
    target.once('destroyed', closed)
    try {
      target.send(IpcChannel.Python_ExecutionRequest, { id, script, context, timeout } satisfies PythonExecutionRequest)
      return await promise
    } finally {
      clearTimeout(timer)
      signal.removeEventListener('abort', abort)
      target.removeListener('destroyed', closed)
      this.pending.delete(id)
    }
  }
}
