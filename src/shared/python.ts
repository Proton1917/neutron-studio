import type { OutputFor } from '@shared/ipc/types'

export const PYTHON_DEFAULT_TIMEOUT_MS = 60_000

export function pythonTimeoutMs(timeout: unknown): number {
  if (typeof timeout !== 'number' || !Number.isFinite(timeout)) return PYTHON_DEFAULT_TIMEOUT_MS
  return Math.min(Math.max(timeout, 1000), 600_000)
}

export interface PythonExecutionRequest {
  id: string
  script: string
  context: Record<string, unknown>
}

export type PyodideExecutionResult = OutputFor<'python.execute'>

export type PythonExecutionResponse = { id: string; output: PyodideExecutionResult } | { id: string; error: string }
