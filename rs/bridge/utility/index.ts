import { Channel, invoke } from '@tauri-apps/api/core'

import { parseProfileStarters } from '@shared/ai/profileStarters'
import { isUniqueModelId } from '@shared/data/types/model'
import { IpcError } from '@shared/ipc/errors/IpcError'
import { translateErrorCodes } from '@shared/ipc/errors/translate'
import type { InputFor, OutputFor } from '@shared/ipc/types'
import { isQwenMTModel } from '@shared/utils/model'

import type { ModelConfig, Usage } from '../../src/types'
import type { Bridge } from '../contract'
import { resolveModels } from '../model'
import { configure } from '../model/selection'
import { getPreference } from '../preferences'
import { getModel, getModelConfig, getProvider } from '../providers'
import { findLanguage, installHistory } from './history'

type Generate = InputFor<'ai.text.generate'>
type Translation = InputFor<'translate.open'>
type Turn = { role: 'user' | 'assistant'; text: string }
type Request = { model: ModelConfig; system: string; turns: Turn[]; timeoutMs?: number }
type Reply = OutputFor<'ai.text.generate'>
type Event =
  | { type: 'delta'; text: string }
  | { type: 'error'; message: string }
  | { type: 'done'; text: string; usage: Usage }
const active = new Map<string, { cancelled: boolean; running: boolean }>()

export async function abortTranslation(streamId: string) {
  const job = active.get(streamId)
  if (!job || job.cancelled) return
  job.cancelled = true
  if (job.running) await invoke('utility_abort', { requestId: streamId })
}

function aborted() {
  return new DOMException('已停止生成', 'AbortError')
}

async function run(requestId: string, prepare: () => Promise<Request>, delta?: (text: string) => void): Promise<Reply> {
  if (active.has(requestId)) throw new Error('该请求正在处理')
  const job = { cancelled: false, running: false }
  active.set(requestId, job)
  try {
    const request = await prepare()
    if (job.cancelled) throw aborted()
    return await new Promise<Reply>((resolve, reject) => {
      const events = new Channel<Event>((event) => {
        if (job.cancelled) return reject(aborted())
        if (event.type === 'error') return reject(new Error(event.message))
        if (event.type === 'delta') return delta?.(event.text)
        const { input, output, cached, reasoning } = event.usage
        resolve({
          text: event.text,
          usage: {
            inputTokens: input,
            outputTokens: output,
            totalTokens: input + output,
            inputTokenDetails: { noCacheTokens: undefined, cacheReadTokens: cached, cacheWriteTokens: undefined },
            outputTokenDetails: { textTokens: undefined, reasoningTokens: reasoning }
          }
        })
      })
      job.running = true
      void invoke('utility_text', { input: { ...request, requestId, stream: !!delta }, events }).catch((error) =>
        reject(new Error(String(error)))
      )
    })
  } finally {
    active.delete(requestId)
  }
}

async function prepareText(input: Generate): Promise<Request> {
  const { prompt, messages, uniqueModelId, assistantId, reasoningEffort, serviceTier, requestOptions } = input
  if (prompt !== undefined && messages) throw new Error('请只提供一组输入内容')
  if (input.mcpToolIds?.length || requestOptions?.headers) throw new Error('文本辅助操作不支持调用工具或覆盖请求头')
  const turns: Turn[] = []
  const context = input.system ? [input.system] : []
  if (prompt !== undefined) turns.push({ role: 'user', text: prompt })
  for (const { role, content } of messages ?? []) {
    if (role === 'system') {
      if (turns.length) throw new Error('系统提示词必须位于对话开头')
      context.push(content)
    } else if (role === 'tool') throw new Error('文本辅助操作不接受工具结果')
    else {
      const text =
        typeof content === 'string'
          ? content
          : content
              .map((part) => {
                if (part.type !== 'text') throw new Error('此操作只接受文字')
                return part.text
              })
              .join('')
      turns.push({ role, text })
    }
  }
  const {
    models: [model]
  } = await resolveModels({ uniqueModelId, assistantId, reasoningEffort, serviceTier })
  return { model, turns, system: context.join('\n\n'), timeoutMs: requestOptions?.timeout }
}

async function prepareTranslation({ text, targetLangCode }: Translation): Promise<Request> {
  const id = getPreference('feature.translate.model_id')
  if (!id || !isUniqueModelId(id)) throw new Error('translate.error.not_configured')
  const [target, model, config] = await Promise.all([findLanguage(targetLangCode), getModel(id), getModelConfig(id)])
  const provider = await getProvider(model.providerId)
  if (!model.isEnabled || !provider.isEnabled) throw new Error('translate.error.not_configured')
  const prompt = isQwenMTModel(model)
    ? text
    : getPreference('feature.translate.model_prompt').replaceAll(/{{target_language}}|{{text}}/g, (key) =>
        key === '{{target_language}}' ? target.value : text
      )
  config.temperature = getPreference('feature.translate.enable_temperature')
    ? getPreference('feature.translate.temperature')
    : null
  config.options = { ...config.options }
  if (getPreference('feature.translate.enable_top_p')) config.options.topP = getPreference('feature.translate.top_p')
  else delete config.options.topP
  const selected = configure(config, model, provider, {
    reasoningEffort: getPreference('feature.translate.reasoning_effort')
  })
  return { model: selected.config, turns: [{ role: 'user', text: prompt }], system: '' }
}

function translate(bridge: Bridge, input: Translation) {
  const { streamId: topicId } = input
  if (!topicId.startsWith('translate:') || active.has(topicId)) throw new Error('翻译请求标识无效或重复')
  if (!input.text.trim()) throw new Error('请输入要翻译的文字')
  const emit = (delta: string) =>
    bridge.emit('ai.stream.chunk', { topicId, chunk: { type: 'text-delta', id: topicId, delta } })
  let streamed = ''
  void run(
    topicId,
    () => prepareTranslation(input),
    (delta) => {
      streamed += delta
      emit(delta)
    }
  )
    .then(({ text }) => {
      // Some providers include the last span only in the terminal event.
      if (!text.startsWith(streamed)) throw new Error('翻译返回内容不完整，请重试')
      if (text.length > streamed.length) emit(text.slice(streamed.length))
      bridge.emit('ai.stream.done', { topicId, status: 'success', isTopicDone: true })
    })
    .catch((error) =>
      bridge.emit('ai.stream.error', {
        topicId,
        isTopicDone: true,
        error: { name: error?.name ?? 'Error', message: error?.message ?? String(error), stack: null }
      })
    )
  return { streamId: topicId }
}

const suggestions = new Map<string, Promise<OutputFor<'ai.profile_starters.generate'>>>()
function starters(input: InputFor<'ai.profile_starters.generate'>) {
  const uniqueModelId = getPreference('chat.default_model_id')
  if (!uniqueModelId || !isUniqueModelId(uniqueModelId) || input.mode !== 'assistant') return null
  const key = JSON.stringify([uniqueModelId, input.ownerId, input.identityHash])
  const existing = suggestions.get(key)
  if (existing) return existing
  const result = run('starter:' + crypto.randomUUID(), () =>
    prepareText({
      uniqueModelId,
      system: input.system,
      prompt: input.prompt,
      reasoningEffort: 'none',
      requestOptions: { timeout: 30000 }
    })
  )
    .then(({ text }) => parseProfileStarters(text, input.mode))
    .finally(() => suggestions.delete(key))
  suggestions.set(key, result)
  return result
}

export function install(bridge: Bridge) {
  installHistory(bridge)
  bridge.rpc('ai.text.generate', (input: Generate) => {
    const requestId = input.requestId
    const delta =
      requestId && input.streamDeltas
        ? (text: string) => bridge.emit('ai.text.delta', { requestId, delta: text })
        : undefined
    return run('text:' + (requestId ?? crypto.randomUUID()), () => prepareText(input), delta)
  })
  bridge.rpc('ai.text.abort', ({ requestId }) => abortTranslation('text:' + requestId))
  bridge.rpc('ai.profile_starters.generate', starters)
  bridge.rpc('translate.open', (input) => translate(bridge, input))
  bridge.rpc('translate.pdf.start', () => {
    throw new IpcError(
      translateErrorCodes.PDF_DEPENDENCY_NOT_INSTALLED,
      '此版本不包含 BabelDOC 版式翻译，请使用文本翻译。'
    )
  })
  bridge.rpc('translate.pdf.cancel', () => {
    throw new Error('没有正在运行的 PDF 版式翻译任务')
  })
  window.addEventListener('pagehide', () => {
    for (const requestId of active.keys()) void abortTranslation(requestId)
  })
}
