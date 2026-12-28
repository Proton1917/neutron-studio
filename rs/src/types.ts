import type { AiUsagePricingSnapshot } from '@shared/data/types/aiUsageRecord'

export interface UsagePricing {
  snapshot: AiUsagePricingSnapshot | null
  reportedCurrency?: AiUsagePricingSnapshot['currency']
}

/** Shared IPC types. The serialized Rust contract is core/src/model.rs. */
export type Protocol = 'chat' | 'openRouter' | 'deepSeek' | 'responses' | 'anthropic' | 'xai'
export interface ModelConfig {
  id: string
  name: string
  protocol: Protocol
  endpoint: string
  model: string
  temperature: number | null
  maxTokens: number | null
  contextWindow: number | null
  effort: string | null
  provider: Record<string, unknown> | null
  options?: {
    usagePricing?: UsagePricing
    openRouterProtocol?: 'openai-responses' | 'anthropic-messages'
    topP?: number
    serviceTier?: string
    reasoningSummary?: string
    fastMode?: boolean
    customParameters?: Record<string, unknown>
    clientWeb?: { search?: string; fetch?: string }
    webSearch?: {
      maxResults: number
      excludedDomains: string[]
      fetch: boolean
      contextSize?: 'low' | 'medium' | 'high'
    }
  }
  vision: boolean
  pdf: boolean
  tools: boolean
  retries: number
  maxToolRounds: number
}
export interface Attachment {
  name: string
  mime: string
  data: string
  layout?: { format: 'pdf' | 'images'; pages: number; content: string[] }
}
export interface Assistant {
  id: string
  name: string
  prompt: string
  createdAt: number
}
export interface Topic {
  id: string
  assistantId: string
  title: string
  archived: boolean
  activeLeafId: string | null
  updatedAt: number
}
export interface Usage {
  input: number
  output: number
  reasoning: number
  cached: number
  cacheWritten?: number
  cost: number | null
}
export interface RoundTiming {
  completedAt: number
  timeCompletionMs: number
  timeFirstTokenMs: number | null
  timeThinkingMs: number | null
}
export interface MessageTimings {
  startedAt: number | null
  completedAt: number | null
  rounds: (RoundTiming | null)[]
  thinking: { startedAt: number | null; durationMs: number | null }[]
  spans: {
    kind: 'approval-wait' | 'tool-execution'
    toolCallId: string
    toolName: string
    startedAt: number
    completedAt: number | null
  }[]
}
export interface ToolCall {
  id: string
  name: string
  arguments: unknown
}
export type ToolStatus = 'pending' | 'running' | 'success' | 'rejected' | 'failed' | 'cancelled' | 'uncertain'
export type Status = 'complete' | 'streaming' | 'approval' | 'running' | 'stopped' | 'interrupted' | 'error' | 'length'
export type Segment =
  | { kind: 'text'; text: string }
  | { kind: 'thinking'; text: string }
  | { kind: 'notice'; text: string }
  | {
      kind: 'tool'
      call: ToolCall
      status: ToolStatus
      approved: boolean | null
      result: string | null
      image: string | null
      progress: string | null
    }

export interface Message {
  id: string
  topicId: string
  parentId: string | null
  role: 'user' | 'assistant'
  createdAt: number
  revision: number
  attemptId: string
  sequence: number
  awaitingInput?: boolean
  contextBoundary?: boolean
  groupId: string | null
  model: ModelConfig | null
  segments: Segment[]
  translations?: unknown[]
  attachments: Attachment[]
  status: Status
  toolResumeBlocked?: boolean
  error: string | null
  finishReason: string | null
  usage: Usage
  roundUsage: Usage[]
  usagePricing?: UsagePricing
  summaryModels?: Record<
    number,
    Pick<ModelConfig, 'id' | 'model' | 'name' | 'protocol'> & { usagePricing?: UsagePricing }
  >
  timings?: MessageTimings
  remainingRounds: number
  pro: unknown | null
}
export function isActive(message: Message): boolean {
  return message.status === 'streaming' || message.status === 'approval' || message.status === 'running'
}
