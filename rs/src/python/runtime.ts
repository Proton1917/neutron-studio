import { Channel, invoke } from '@tauri-apps/api/core'

import workerSource from './pyodide.worker.js?raw'

export type Output = { text: string; image?: string; failed: boolean }
type Job = { kind: 'start'; id: string; code: string; context: Record<string, unknown> } | { kind: 'stop'; id: string }

export function attachPython() {
  const channel = new Channel<Job>()
  const indexURL = new URL('/python/', location.href).href
  const source = URL.createObjectURL(new Blob([workerSource], { type: 'text/javascript' }))
  let active: { id: string; stop: () => void } | undefined

  function stop() {
    active?.stop()
    active = undefined
  }

  channel.onmessage = (job) => {
    const id = job.id
    if (job.kind === 'stop') {
      if (active?.id === id) stop()
      return
    }

    const finish = (output: Output) => {
      if (active?.id !== id) return
      stop()
      void invoke('python_finish', { id, output })
    }
    stop()
    try {
      // Only the private reply port can complete this job. Ignore ambient worker messages.
      const { port1, port2 } = new MessageChannel()
      const worker = new Worker(source, { type: 'module' })
      active = {
        id,
        stop() {
          port1.close()
          worker.terminate()
        }
      }
      port1.onmessage = ({ data }: MessageEvent<Output>) => finish(data)
      worker.onerror = (e) => finish({ failed: true, text: e.message || 'Python 沙盒启动失败' })
      port1.onmessageerror = () => finish({ failed: true, text: '无法读取 Python 执行结果' })
      worker.postMessage({ code: job.code, context: job.context, indexURL }, [port2])
    } catch (e) {
      stop()
      void invoke('python_finish', { id, output: { failed: true, text: String(e) } })
    }
  }
  window.addEventListener(
    'pagehide',
    () => {
      stop()
      URL.revokeObjectURL(source)
    },
    { once: true }
  )
  return invoke<void>('python_attach', { channel })
}
