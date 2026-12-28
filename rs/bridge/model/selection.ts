import { nearestThinkingOption } from '@shared/ai/reasoning'
import type { AssistantSettings } from '@shared/data/types/assistant'
import type { Model, ServiceTierSelection } from '@shared/data/types/model'
import type { Provider } from '@shared/data/types/provider'
import type { ReasoningEffortOption } from '@shared/types/aiSdk'
import { mapRegexToPatterns } from '@shared/utils/blacklistMatchPattern'
import {
  isClaudeFixedSamplingModel,
  isClaudeReasoningModel,
  isMaxTemperatureOneModel,
  isNonChatModel,
  isOpenAIDeepResearchModel,
  isOpenAIWebSearchChatCompletionOnlyModel,
  isSupportTemperatureModel,
  isSupportTopPModel,
  isTemperatureTopPMutuallyExclusiveModel
} from '@shared/utils/model'
import { getProModeEffort, resolveProMode } from '@shared/utils/proMode'
import { isSupportFastMode, resolveWebToolRoutes } from '@shared/utils/provider'
import { resolveProviderBilling } from '@shared/utils/providerBilling'
import { getDefaultProviderBilling } from '@shared/utils/providerBillingDefaults'
import { createAiUsagePricingSnapshot, hasFreeVariantModelId } from '@shared/utils/usagePricing'

import type { ModelConfig } from '../../src/types'

export interface Selection {
  assistantId?: string | null
  topicModelId?: string | null
  uniqueModelId?: string
  mentionedModelIds?: readonly string[]
  proModeModelId?: string
  reasoningEffort?: ReasoningEffortOption
  serviceTier?: ServiceTierSelection
  fastMode?: boolean
  webSearch?: {
    maxResults: number
    excludeDomains: string[]
    modelToolsPreferred: boolean
    client?: { search?: string; fetch?: string }
  }
}

function effortFor(model: Model, requested: ReasoningEffortOption | undefined) {
  const efforts = model.reasoning?.selectableEfforts ?? []
  if (!requested || requested === 'default' || (requested === 'auto' && !efforts.includes('auto'))) {
    return model.userDefaultReasoningEffort ?? null
  }
  if (requested === 'none' || requested === 'auto') return efforts.includes(requested) ? requested : null
  return (
    nearestThinkingOption(
      requested,
      efforts.filter((e) => e !== 'none' && e !== 'auto')
    ) ?? null
  )
}

function searchContextSize(model: Model, maxResults: number) {
  if (isOpenAIDeepResearchModel(model)) return 'medium'
  if (maxResults <= 33) return 'low'
  return maxResults <= 66 ? 'medium' : 'high'
}

function parameters(settings?: AssistantSettings) {
  const params: Record<string, unknown> = Object.create(null)
  for (const entry of settings?.customParameters ?? []) {
    const name = entry.name.trim()
    if (!name) continue
    let value = entry.value
    if (entry.type === 'json' && typeof value === 'string') {
      if (value === 'undefined') continue
      try {
        value = JSON.parse(value)
      } catch {
        throw new Error('请检查自定义参数「' + name + '」的 JSON 格式')
      }
    }
    params[name] = value
  }
  return params
}

export function configure(
  config: ModelConfig,
  model: Model,
  provider: Provider,
  input: Selection,
  settings?: AssistantSettings,
  retries = config.retries
): { config: ModelConfig; pro: boolean } {
  if (isNonChatModel(model)) throw new Error('当前模型不支持对话，请选择文本对话模型')
  const selected = input.proModeModelId === model.id
  const mode = selected ? resolveProMode(provider, model) : undefined
  if (selected && !mode) throw new Error('当前模型和协议不支持 Pro，请重新选择推理强度')
  const pro = mode?.kind === 'collaborative'
  const requested = (mode && getProModeEffort(mode, model)) ?? input.reasoningEffort ?? settings?.reasoning_effort
  const effort =
    mode?.kind === 'request' || (mode?.kind === 'model' && !mode.enabled) ? 'pro' : effortFor(model, requested)
  const options = { ...config.options }
  const started = new Date()
  const rates = resolveProviderBilling(
    model.pricing,
    provider.settings.billing ?? getDefaultProviderBilling(provider, model, config.endpoint),
    config.model,
    started
  )
  const snapshot = createAiUsagePricingSnapshot(rates.pricing, started.toISOString())
  if (snapshot && rates.billing) snapshot.billing = rates.billing
  if (snapshot && hasFreeVariantModelId(config.model)) snapshot.isFreeQuota = !model.hasCustomPricing
  options.usagePricing = {
    snapshot,
    reportedCurrency: provider.reportsActualCost ? (provider.reportedCostCurrency ?? 'USD') : undefined
  }
  delete options.webSearch
  delete options.clientWeb
  if (input.webSearch && !pro) {
    const { maxResults, excludeDomains, modelToolsPreferred, client } = input.webSearch
    const preset = provider.presetProviderId ?? provider.id
    const local = config.tools && config.maxToolRounds > 0
    const server =
      ['openrouter', 'openai', 'openai-chat', 'anthropic', 'deepseek', 'grok'].includes(preset) &&
      (config.protocol !== 'chat' || isOpenAIWebSearchChatCompletionOnlyModel(model))
    const routes = resolveWebToolRoutes(model, server && modelToolsPreferred ? provider : undefined, {
      webSearchEnabled: true,
      clientSearchAvailable: local && Boolean(client?.search),
      clientFetchAvailable: local && Boolean(client?.fetch),
      modelToolsPreferred,
      endpointType: model.endpointTypes?.[0] ?? provider.defaultChatEndpoint ?? undefined,
      reasoningEffort: effort ?? undefined
    })
    if (!modelToolsPreferred && !client?.search && !client?.fetch) {
      throw new Error('请先在网络搜索设置中允许客户端服务，或优先使用模型内置工具。')
    }
    if (routes.webSearch === 'none' && routes.webFetch !== 'client') {
      throw new Error(model.name + ' 的当前接口或推理档位不支持网络搜索，请配置客户端服务或切换模型。')
    }
    if (routes.webSearch === 'server') {
      options.webSearch = {
        maxResults,
        excludedDomains: mapRegexToPatterns(excludeDomains),
        fetch: routes.webFetch === 'server',
        contextSize: preset === 'deepseek' ? undefined : searchContextSize(model, maxResults)
      }
    }
    if (routes.webSearch === 'client' || routes.webFetch === 'client') {
      options.clientWeb = {
        ...(routes.webSearch === 'client' && { search: client?.search }),
        ...(routes.webFetch === 'client' && { fetch: client?.fetch })
      }
    }
  }
  const tier = model.requestControls?.serviceTier
  const choice = input.serviceTier ?? settings?.service_tier
  if (tier) {
    const active = choice && tier.options.includes(choice) ? choice : tier.default
    const value = tier.values?.[active]
    if (value) options.serviceTier = value
  }
  if (input.fastMode && isSupportFastMode(provider, model) && provider.fastMode.transport === 'openai-priority') {
    options.fastMode = true
    options.serviceTier = provider.fastMode.serviceTier ?? 'priority'
  }
  if (settings?.reasoning_summary) options.reasoningSummary = settings.reasoning_summary

  const custom = parameters(settings)
  let maxTokens = config.maxTokens
  let temperature = settings?.enableTemperature ? settings.temperature : config.temperature
  let topP = settings?.enableTopP ? settings.topP : options.topP
  for (const [key, value] of Object.entries(custom)) {
    if (['maxOutputTokens', 'maxTokens', 'max_tokens', 'max_output_tokens', 'max_completion_tokens'].includes(key)) {
      if (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0) throw new Error('输出上限应为正整数')
      maxTokens = Math.min(maxTokens ?? value, value)
    } else if (key === 'temperature' || key === 'topP' || key === 'top_p') {
      if (
        typeof value !== 'number' ||
        !Number.isFinite(value) ||
        value < 0 ||
        value > (key === 'temperature' ? 2 : 1)
      ) {
        throw new Error('请检查助手的温度和 Top P 设置')
      }
      if (key === 'temperature') temperature = value
      else topP = value
    } else {
      continue
    }
    delete custom[key]
  }
  const endpoint = model.endpointTypes?.[0] ?? provider.defaultChatEndpoint
  // The Rust chat adapter applies the selected DeepSeek upstream's own ceiling.
  if (endpoint === 'anthropic-messages') maxTokens ??= model.maxOutputTokens ?? null
  const fixed = isClaudeFixedSamplingModel(model)
  const reasoning = isClaudeReasoningModel(model) && !!effort && effort !== 'none'
  if (fixed) {
    delete custom.topK
    delete custom.top_k
  }
  if (Object.keys(custom).length) options.customParameters = custom
  if (fixed || reasoning || !isSupportTemperatureModel(model)) temperature = null
  else if (temperature !== null && isMaxTemperatureOneModel(model)) temperature = Math.min(1, temperature)
  if (
    topP !== undefined &&
    !fixed &&
    isSupportTopPModel(model) &&
    !(temperature !== null && isTemperatureTopPMutuallyExclusiveModel(model))
  )
    options.topP = reasoning ? Math.max(0.95, topP) : topP
  else delete options.topP

  const upstream = config.protocol === 'openRouter' ? provider.settings.openRouterUpstreams?.[config.model] : undefined
  const limit = settings?.enableMaxToolCalls ? settings.maxToolCalls : undefined
  return {
    pro,
    config: {
      ...config,
      effort,
      temperature,
      maxTokens,
      retries,
      contextWindow: config.contextWindow ?? model.contextWindow ?? null,
      provider: upstream
        ? { ...config.provider, only: [upstream], order: [upstream], allow_fallbacks: false }
        : config.provider,
      maxToolRounds:
        settings && config.maxToolRounds !== 0
          ? limit && limit >= 1 && limit <= 1000
            ? limit
            : 100
          : config.maxToolRounds,
      options: Object.keys(options).length ? options : undefined
    }
  }
}
