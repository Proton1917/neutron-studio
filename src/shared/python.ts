export const PYTHON_DEFAULT_TIMEOUT_MS = 60_000
export const PYTHON_IPC_GRACE_MS = 2_000

export function pythonTimeoutMs(timeout: unknown): number {
  if (typeof timeout !== 'number' || !Number.isFinite(timeout)) return PYTHON_DEFAULT_TIMEOUT_MS
  return Math.min(Math.max(timeout, 1000), 600_000)
}

export interface PythonExecutionRequest {
  id: string
  script: string
  context: Record<string, unknown>
  timeout: number
}

export interface PythonExecutionResponse {
  id: string
  result?: string
  error?: string
}
