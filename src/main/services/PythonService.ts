import { randomUUID } from 'node:crypto'
import { createRequire } from 'node:module'

import type { WebContents } from 'electron'

import { application } from '@application'
import { BaseService, DependsOn, Injectable, Phase, ServicePhase } from '@main/core/lifecycle'
import { WindowType } from '@main/core/window/types'
import { IpcChannel } from '@shared/IpcChannel'
import type { PyodideExecutionResult, PythonExecutionRequest, PythonExecutionResponse } from '@shared/python'

interface Change {
  id: string
  kind: 'start' | 'finished' | 'timeout' | 'cancelled'
  interrupt: boolean
}

interface Scheduler {
  submit(id: string, timeout: number): void
  finish(id: string): void
  cancel(id: string): void
  close(): void
}

const nativeRequire = createRequire(import.meta.url)

// Rust 只接收任务标识和时限。脚本、图片和 Promise 留在 Electron 的 IPC 两端。
class PythonSession {
  private readonly scheduler: Scheduler
  private readonly calls = new Map<
    string,
    {
      notify: (change: Change) => void
      respond: (response: PythonExecutionResponse) => void
      reject: (reason: Error) => void
    }
  >()

  constructor(
    private readonly target: WebContents,
    private readonly onClose: () => void
  ) {
    const { PythonScheduler } = nativeRequire(application.getPath('feature.python_scheduler.native_file')) as {
      PythonScheduler: new (notify: (changes: Change[]) => void) => Scheduler
    }
    this.scheduler = new PythonScheduler((changes) => {
      for (const change of changes) this.calls.get(change.id)?.notify(change)
    })
    target.once('destroyed', this.onDestroyed)
    target.once('render-process-gone', this.onGone)
    target.on('did-start-navigation', this.onNavigate)
  }

  private readonly onDestroyed = () => this.close('Python execution window closed')
  private readonly onGone = () => this.close('Python renderer exited')
  private readonly onNavigate = (_event: Electron.Event, _url: string, inPlace: boolean, mainFrame: boolean) => {
    if (mainFrame && !inPlace) this.close('Python execution window reloaded')
  }

  respond(response: PythonExecutionResponse) {
    this.calls.get(response.id)?.respond(response)
  }

  async run(script: string, context: Record<string, unknown>, timeout: number, signal?: AbortSignal) {
    const id = randomUUID()
    const { promise, resolve, reject } = Promise.withResolvers<PyodideExecutionResult>()
    let response: PythonExecutionResponse
    const abort = () => this.scheduler.cancel(id)
    this.calls.set(id, {
      reject,
      respond: (value) => {
        response = value
        this.scheduler.finish(id)
      },
      notify: ({ kind, interrupt }) => {
        try {
          if (interrupt) this.target.send(IpcChannel.Python_ExecutionCancel, id)
          switch (kind) {
            case 'start':
              if (!signal?.aborted)
                this.target.send(IpcChannel.Python_ExecutionRequest, {
                  id,
                  script,
                  context
                } satisfies PythonExecutionRequest)
              break
            case 'timeout':
              reject(new Error(`Python execution timed out after ${timeout} ms`))
              break
            case 'cancelled':
              reject(signal?.reason)
              break
            case 'finished':
              if ('error' in response) reject(new Error(response.error))
              else resolve(response.output)
          }
        } catch (error) {
          if (kind === 'start') this.scheduler.cancel(id)
          reject(error)
        }
      }
    })
    signal?.addEventListener('abort', abort, { once: true })
    try {
      this.scheduler.submit(id, timeout)
      return await promise
    } finally {
      signal?.removeEventListener('abort', abort)
      this.calls.delete(id)
    }
  }

  close(reason: string) {
    this.target.removeListener('destroyed', this.onDestroyed)
    this.target.removeListener('render-process-gone', this.onGone)
    this.target.removeListener('did-start-navigation', this.onNavigate)
    this.onClose()
    this.scheduler.close()
    for (const call of this.calls.values()) call.reject(new Error(reason))
    this.calls.clear()
  }
}

@Injectable('PythonService')
@ServicePhase(Phase.WhenReady)
@DependsOn(['WindowManager'])
export class PythonService extends BaseService {
  private sessions = new Map<WebContents, PythonSession>()

  protected async onInit() {
    this.ipcOn(IpcChannel.Python_ExecutionResponse, (event, response: PythonExecutionResponse) => {
      this.sessions.get(event.sender)?.respond(response)
    })
  }

  protected async onStop() {
    for (const [target, session] of this.sessions) {
      session.close('Python service stopped')
      if (!target.isDestroyed()) target.send(IpcChannel.Python_ExecutionCancel)
    }
  }

  public async runScript(
    target: WebContents,
    script: string,
    context: Record<string, unknown>,
    timeout: number,
    signal?: AbortSignal
  ) {
    signal?.throwIfAborted()
    let session = this.sessions.get(target)
    if (!session) {
      session = new PythonSession(target, () => this.sessions.delete(target))
      this.sessions.set(target, session)
    }
    return session.run(script, context, timeout, signal)
  }

  public async executeScript(
    script: string,
    context: Record<string, unknown>,
    timeout: number,
    signal: AbortSignal
  ): Promise<string> {
    const window = application.get('WindowManager').getWindowsByType(WindowType.Main)[0]
    if (!window) throw new Error('Main window not found')
    const result = await this.runScript(window.webContents, script, context, timeout, signal)
    if (result.failed) throw new Error(result.text)
    return result.text
  }
}
