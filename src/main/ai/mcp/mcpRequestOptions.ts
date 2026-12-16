import type { RequestOptions } from '@modelcontextprotocol/client'

import { pythonTimeoutMs } from '@shared/python'
import { BuiltinMcpServerNames } from '@shared/utils/mcp'

const PYTHON_TRANSPORT_GRACE_MS = 4_000

/** The slice of per-server config that governs tool-call timeouts. */
export interface McpCallPolicy {
  type?: string
  name?: string
  /** User-configured timeout in seconds; falls back to the SDK's 60s default. */
  timeout?: number
  /** Long Running Mode: progress notifications reset the timer, up to a 10min ceiling. */
  longRunning?: boolean
}

/**
 * Derive MCP SDK RequestOptions from per-server user config.
 * Single source of truth for timeout policy — consumed by McpRuntimeService on the live
 * config it reads per call (#20266).
 */
export function resolveMcpRequestOptions(
  policy?: McpCallPolicy,
  tool?: string,
  args?: unknown
): RequestOptions & { timeout: number } {
  if (
    !policy?.timeout &&
    policy?.type === 'inMemory' &&
    policy.name === BuiltinMcpServerNames.python &&
    tool === 'python_execute'
  ) {
    const timeout = args && typeof args === 'object' && 'timeout' in args ? args.timeout : undefined
    // Rust 统一计时，MCP 额外留出终止 Worker 和回传错误的时间。
    return { timeout: pythonTimeoutMs(timeout) + PYTHON_TRANSPORT_GRACE_MS, resetTimeoutOnProgress: false }
  }
  return {
    timeout: policy?.timeout ? policy.timeout * 1000 : 60_000,
    resetTimeoutOnProgress: policy?.longRunning ?? false,
    maxTotalTimeout: policy?.longRunning ? 10 * 60 * 1000 : undefined
  }
}

/**
 * setTimeout-safe maximum (~24.8 days) standing in for "no timeout" — the SDK offers no way
 * to disable the request timer. The Pi forwarding clients impose no budget of their own:
 * McpRuntimeService owns every timeout decision on the live per-server config (#20266).
 */
export const MCP_FORWARDING_TIMEOUT_MS = 2 ** 31 - 1
