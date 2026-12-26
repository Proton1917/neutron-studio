import { Channel, invoke } from '@tauri-apps/api/core'
import { Play, Square } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'

import { Button } from '../shell'
import workerSource from './pyodide.worker.js?raw'

import './Python.css'

type Output = { text: string; image?: string; failed: boolean }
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

export function PythonRunner({ code }: { code: string }) {
  const current = useRef<string | null>(null)
  const [running, setRunning] = useState(false)
  const [seconds, setSeconds] = useState('120')
  const [output, setOutput] = useState<Output>()

  function cancel() {
    if (current.current) void invoke('python_cancel', { id: current.current })
  }

  useEffect(() => {
    setOutput(undefined)
    setRunning(false)
    return () => {
      cancel()
      current.current = null
    }
  }, [code])

  async function execute() {
    if (current.current) return
    const id = crypto.getRandomValues(new Uint32Array(4)).join('-')
    current.current = id
    setRunning(true)
    setOutput(undefined)
    try {
      const args = { code, timeout: Number(seconds) * 1000 }
      const result = await invoke<Output>('python_execute', { id, args })
      if (current.current === id) setOutput(result)
    } catch (e) {
      if (current.current === id) setOutput({ failed: true, text: String(e) })
    } finally {
      if (current.current === id) {
        current.current = null
        setRunning(false)
      }
    }
  }

  return (
    <section className="rs-python">
      <div className="rs-python-controls">
        {running ? (
          <Button size="sm" onClick={cancel}>
            <Square size={13} />
            停止执行
          </Button>
        ) : (
          <Button size="sm" onClick={execute} disabled={!code.trim() || !(+seconds >= 1 && +seconds <= 600)}>
            <Play size={13} />
            运行 Python
          </Button>
        )}
        <label title="包含排队与启动时间，1 到 600 秒">
          时限
          <input
            type="number"
            min={1}
            max={600}
            value={seconds}
            disabled={running}
            onChange={(e) => setSeconds(e.currentTarget.value)}
          />
          秒
        </label>
      </div>
      <div role="status">
        {running && '等待 Python 执行结果…'}
        {output && <pre data-failed={output.failed}>{output.text}</pre>}
        {output?.image && <img src={output.image} alt="Python 绘图结果" />}
      </div>
    </section>
  )
}
