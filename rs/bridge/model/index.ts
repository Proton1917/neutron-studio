import { Channel, invoke } from '@tauri-apps/api/core'
import * as z from 'zod'

import { parseUniqueModelId, type ListedModels } from '@shared/data/types/model'
import { LogoImageIntentSchema } from '@shared/ipc/schemas/entityImage'
import { isNonChatModel } from '@shared/utils/model'

import type { Bridge } from '../contract'
import { getAssistant } from '../library'
import { getPreference } from '../preferences'
import {
  getDefaultModelId,
  getModel,
  getModelConfig,
  getProvider,
  getProviderConfig,
  resolveConfiguredModel,
  setProviderLogo,
  syncMetadata
} from '../providers'
import { projectModel, registry } from '../providers/catalog'
import { catalogModels, commonUpstreams, presetSchema, protocols } from './catalog'
import { configure, type Selection } from './selection'

async function resolveProSummaryModel() {
  const selected = await resolveConfiguredModel(getPreference('feature.quick_assistant.model_id'))
  if (!selected) return null
  const { config, model, provider } = selected
  if (!model.isEnabled || !provider.isEnabled || isNonChatModel(model)) return null
  return configure(config, model, provider, { reasoningEffort: 'none' }, undefined, 0).config
}

export async function resolveModels(input: Selection, current?: Awaited<ReturnType<typeof getAssistant>>) {
  const assistant = current ?? (input.assistantId ? await getAssistant(input.assistantId) : undefined)
  const selected = input.uniqueModelId ?? input.topicModelId ?? assistant?.modelId
  if (assistant && !selected && !input.mentionedModelIds?.length) throw new Error('当前助手未设置模型，请先选择模型')
  const ids = input.mentionedModelIds?.length ? input.mentionedModelIds : [selected ?? (await getDefaultModelId())]
  const retry = getPreference('chat.retry.enabled')
  const attempts = Math.max(1, Math.min(10, Math.trunc(getPreference('chat.retry.max_attempts'))))
  const choices = await Promise.all(
    ids.map(async (id) => {
      const selectedModel = await resolveConfiguredModel(id)
      if (!selectedModel) throw new Error('找不到模型，请检查供应商和模型设置')
      const { config, model, provider } = selectedModel
      if (!model.isEnabled || !provider.isEnabled) throw new Error('当前模型或供应商已停用，请在设置中启用或切换模型')
      return configure(
        config,
        model,
        provider,
        ids.length === 1 ? input : { ...input, proModeModelId: undefined },
        assistant?.settings,
        retry ? attempts : config.retries
      )
    })
  )
  const pro = choices.length === 1 && choices[0].pro
  return {
    models: choices.map((choice) => choice.config),
    pro,
    ...(pro && { proSummaryModel: await resolveProSummaryModel() })
  }
}

interface Listing {
  providerId?: string
  assistantId?: string
  syncMetadata?: boolean
  throwOnError?: boolean
}

async function listModels(request: Listing): Promise<ListedModels> {
  let id = request.providerId
  if (!id && request.assistantId) {
    const assistant = await getAssistant(request.assistantId)
    if (assistant.modelId) id = parseUniqueModelId(assistant.modelId).providerId
  }
  if (!id) throw new Error('请选择供应商或为助手设置模型')
  const provider = await getProvider(id)
  const preset = provider.presetProviderId ?? provider.id
  const bundled = () =>
    registry
      .getOverridesForProvider(preset)
      .filter((m) => !m.disabled)
      .map((m) => projectModel(provider, m.apiModelId ?? m.modelId))
  if (provider.modelListSource === 'registry') return { models: bundled() }
  let rows: unknown[]
  try {
    rows = await invoke<unknown[]>('list_provider_models', {
      model: await getProviderConfig(id),
      source: { kind: 'models' }
    })
  } catch (error) {
    if (request.throwOnError) throw error
    return { models: [] }
  }
  const models = catalogModels(id, rows)
  if (request.syncMetadata && id === 'openrouter') await syncMetadata(id, models)
  if (provider.supplementModelsFromRegistry) {
    const ids = new Set(models.map((m) => m.id))
    models.push(...bundled().filter((m) => !ids.has(m.id)))
  }
  return { models }
}

async function checkModel(input: Selection & { apiKeyOverride?: string; timeout?: number; signal?: AbortSignal }) {
  const { signal } = input
  const deadline = Date.now() + (input.timeout ?? 15000)
  signal?.throwIfAborted()
  const id = input.uniqueModelId ?? (input.assistantId && (await getAssistant(input.assistantId)).modelId)
  if (!id) throw new Error('请选择要检测的模型')
  const [config, model] = await Promise.all([getModelConfig(id), getModel(id)])
  const provider = await getProvider(model.providerId)
  const probe = configure(config, model, provider, { reasoningEffort: 'none' })
  signal?.throwIfAborted()
  const timeoutMs = deadline - Date.now()
  if (timeoutMs <= 0) throw new Error('检测模型超时，尚未发送请求。')
  const requestId = crypto.randomUUID()
  let abort: (() => void) | undefined
  try {
    return await new Promise<{ latency: number }>((resolve, reject) => {
      abort = () => {
        void invoke('cancel_provider_check', { requestId }).then(() => reject(signal?.reason), reject)
      }
      signal?.addEventListener('abort', abort, { once: true })
      const reply = new Channel<{ Ok: { latency: number } } | { Err: string }>((result) => {
        if (signal?.aborted) reject(signal.reason)
        else if ('Err' in result) reject(new Error(result.Err))
        else resolve(result.Ok)
      })
      void invoke('check_provider_model', {
        model: probe.config,
        apiKeyOverride: input.apiKeyOverride,
        timeoutMs,
        requestId,
        reply
      }).catch(reject)
    })
  } finally {
    if (abort) signal?.removeEventListener('abort', abort)
  }
}

export async function getOpenRouterRoutes(modelId: string, deadline = Date.now() + 15000) {
  const model = await getProviderConfig('openrouter')
  const read = (kind: 'preset' | 'endpoints' | 'models', id?: string) => {
    const timeoutMs = deadline - Date.now()
    if (timeoutMs <= 0) throw new Error('获取模型路由超时')
    return invoke<unknown>('list_provider_models', { model, source: { kind, id }, timeoutMs })
  }
  const rows = z
    .array(z.object({ id: z.string(), endpoints: z.array(z.string()).nullish() }))
    .parse(await read('models'))
  const paths = rows.find((row) => row.id === modelId)?.endpoints
  const choices = protocols(paths)
  if (!paths || !choices.length) return { protocols: choices, upstreams: [] }
  const preset = modelId.startsWith('@preset/') ? presetSchema.parse(await read('preset', modelId.slice(8))) : undefined
  const ids = preset ? [...new Set([...(preset.model ? [preset.model] : []), ...(preset.models ?? [])])] : [modelId]
  const endpoints = await Promise.all(ids.map((id) => read('endpoints', id)))
  return { protocols: choices, upstreams: commonUpstreams(endpoints, preset ?? {}) }
}

async function setLogo({ providerId, image }: { providerId: string; image: unknown }) {
  const edit = LogoImageIntentSchema.parse(image)
  let logoSrc: string | undefined
  if (edit.kind === 'image') {
    let bytes = ''
    for (let i = 0; i < edit.data.length; i += 8192) bytes += String.fromCharCode(...edit.data.subarray(i, i + 8192))
    logoSrc = 'data:image/webp;base64,' + btoa(bytes)
  }
  await setProviderLogo(providerId, edit.kind === 'key' ? edit.key : undefined, logoSrc)
}

export function install(bridge: Bridge) {
  bridge.rpc('ai.provider.model.list', listModels)
  bridge.rpc('ai.provider.model.check', checkModel)
  bridge.rpc('provider.set_logo', setLogo)
  bridge.rpc('proxy.test_connection', ({ mode, url, bypassRules }) =>
    invoke('test_proxy_connection', { mode, url, bypassRules })
  )
}
