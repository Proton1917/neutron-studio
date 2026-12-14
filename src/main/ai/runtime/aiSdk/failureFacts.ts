import {
  APICallError,
  type FinishReason,
  InvalidResponseDataError,
  InvalidToolInputError,
  JSONParseError,
  LoadAPIKeyError,
  NoSuchToolError,
  RetryError,
  TypeValidationError
} from 'ai'

import { providerFailureFacts } from '@main/ai/errorReporting'
import { ProviderTransportError } from '@main/ai/utils/customFetch'
import { getTerminalModelError } from '@main/ai/utils/retryError'
import { ProviderContextOverflowError } from '@shared/ai/providerError'
import type { FailureFacts } from '@shared/types/errorReporting'
import { isCancellation } from '@shared/utils/errorReporting'

import { ToolLoopTerminalError } from './loop/toolLoopTermination'

const MISSING_FINISH_REASON_MESSAGE = 'Response stream ended without a finish reason.'

export function getProviderFinishError(
  step: { finishReason: FinishReason; rawFinishReason?: string } | undefined,
  providerId?: string
) {
  // OpenRouter 在缺失结束帧时也返回 other，保留显式的供应商扩展原因。
  if (providerId === 'openrouter' && step?.finishReason === 'other' && !step.rawFinishReason) {
    return new InvalidResponseDataError({ message: MISSING_FINISH_REASON_MESSAGE, data: undefined })
  }
  // OpenRouter SDK 会把原始 error 归为 other。记录用量后再决定能否提交成功状态。
  if (step?.rawFinishReason === 'error' || step?.finishReason === 'error') {
    return Object.assign(
      new InvalidResponseDataError({ message: 'Provider ended generation with finish_reason=error.', data: undefined }),
      {
        finishReason: step.rawFinishReason ?? step.finishReason,
        providerErrorCategory: 'server',
        i18nKey: 'provider_generation_failed'
      }
    )
  }
  return undefined
}

export class MissingFinishReasonError extends Error {
  readonly i18nKey = 'missing_finish_reason'

  constructor(
    cause: Error,
    readonly providerId: string,
    readonly modelId: string
  ) {
    super(cause.message, { cause })
    this.name = 'MissingFinishReasonError'
  }
}

export function isMissingFinishReason(error: unknown): error is InvalidResponseDataError {
  return InvalidResponseDataError.isInstance(error) && error.message === MISSING_FINISH_REASON_MESSAGE
}

export type RecoverableModelTransportFailure = 'network-unavailable' | 'interrupted'

export function recoverableModelTransportFailure(error: unknown): RecoverableModelTransportFailure | undefined {
  for (let current = error, depth = 0; current instanceof Error && depth < 12; depth++) {
    if (APICallError.isInstance(current) && current.statusCode !== undefined && current.statusCode >= 400)
      return undefined
    if (isCancellation(current)) return undefined
    if (current instanceof ProviderTransportError && current.reason === 'stream') return 'interrupted'
    if (current instanceof MissingFinishReasonError || isMissingFinishReason(current)) return 'interrupted'
    const code = 'code' in current && typeof current.code === 'string' ? current.code : undefined
    const chromiumCode = /^net::(ERR_[A-Z0-9_]+)$/.exec(current.message)?.[1]
    switch (code ?? chromiumCode) {
      case 'ERR_INTERNET_DISCONNECTED':
      case 'ERR_NETWORK_IO_SUSPENDED':
      case 'ENETDOWN':
        return 'network-unavailable'
      case 'ERR_NETWORK_CHANGED':
      case 'ERR_CONNECTION_RESET':
      case 'ERR_CONNECTION_CLOSED':
      case 'ERR_CONNECTION_ABORTED':
      case 'ERR_INCOMPLETE_CHUNKED_ENCODING':
      case 'ERR_HTTP2_PROTOCOL_ERROR':
      case 'ERR_TIMED_OUT':
      case 'ERR_CONNECTION_TIMED_OUT':
      case 'ETIMEDOUT':
      case 'EPIPE':
      case 'UND_ERR_BODY_TIMEOUT':
      case 'ECONNRESET':
      case 'ECONNABORTED':
      case 'UND_ERR_SOCKET':
        return 'interrupted'
    }
    current = RetryError.isInstance(current) ? current.lastError : current.cause
  }
  return undefined
}

export function isInterruptedGeneration(cause: unknown) {
  const error = getTerminalModelError(cause)
  if (error instanceof Error && 'finishReason' in error && error.finishReason === 'error') return true
  if (APICallError.isInstance(error) && error.statusCode !== undefined) {
    return error.isRetryable && error.statusCode >= 500
  }
  return recoverableModelTransportFailure(error) !== undefined
}

export function classifyAiSdkFailure(error: unknown, depth = 0): FailureFacts {
  const facts: FailureFacts = {
    runtime: 'ai-sdk',
    source: 'application',
    kind: 'unknown',
    reason: 'execution_failed',
    outcome: 'failed'
  }
  if (isCancellation(error)) return { ...facts, kind: 'expected', reason: 'cancelled', outcome: 'cancelled' }
  if (RetryError.isInstance(error) && depth < 3) return classifyAiSdkFailure(error.lastError, depth + 1)
  if (error instanceof ProviderTransportError) {
    return { ...facts, source: 'environment', kind: 'expected', reason: error.reason }
  }
  if (error instanceof ProviderContextOverflowError) {
    return { ...facts, source: 'provider', kind: 'expected', reason: error.providerErrorCategory }
  }
  if (APICallError.isInstance(error)) {
    return { ...facts, source: 'provider', ...providerFailureFacts(error) }
  }
  if (LoadAPIKeyError.isInstance(error)) return { ...facts, source: 'environment', kind: 'expected', reason: 'auth' }
  if (
    error instanceof ToolLoopTerminalError ||
    InvalidToolInputError.isInstance(error) ||
    NoSuchToolError.isInstance(error)
  ) {
    return { ...facts, source: 'tool', kind: 'expected', reason: 'tool_execution_rejected' }
  }
  if (
    InvalidResponseDataError.isInstance(error) ||
    JSONParseError.isInstance(error) ||
    TypeValidationError.isInstance(error)
  ) {
    return { ...facts, source: 'provider', kind: 'reliability', reason: 'invalid_response' }
  }
  if (error instanceof TypeError || error instanceof ReferenceError || error instanceof SyntaxError) {
    return { ...facts, kind: 'defect', reason: 'runtime_exception' }
  }
  return facts
}
