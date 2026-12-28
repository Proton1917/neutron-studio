import { omit } from 'es-toolkit'

import { buildPersistedEndpointConfigs, createRegistry, inferAdapterFamily } from '@cherrystudio/provider-registry'
import type { CreateModelDto, UpdateModelDto } from '@shared/data/api/schemas/models'
import {
  createUniqueModelId,
  RuntimeModelPricingSchema,
  type EndpointType,
  type Model,
  type ModelCapability,
  type ReasoningEffort
} from '@shared/data/types/model'
import type { Provider } from '@shared/data/types/provider'
import { projectModelParameterSupport } from '@shared/utils/model'

import { bundledCatalog } from '../../../packages/provider-registry/src/bundled-catalog'
import { effortOptions } from '../../src/settings/effortOptions'
import type { ModelConfig } from '../../src/types'
import { chat, endpointType, messages, protocolOf, responses, supported, toModelId } from './identity'

export const registry = createRegistry(bundledCatalog)
const defaults = ['deepseek', 'openrouter', 'anthropic', 'openai', 'grok']
export const presets = [
  ...new Set([
    ...defaults,
    ...registry
      .listProviders()
      .filter(
        (p) =>
          (!p.availableInEditions || p.availableInEditions.includes('global')) &&
          (!p.authMethods || p.authMethods.includes('api-key')) &&
          supported.some((type) => p.endpointConfigs?.[type]?.baseUrl)
      )
      .map((p) => p.id)
  ])
]

export type ProviderMeta = Pick<Provider, 'id'> &
  Partial<
    Pick<
      Provider,
      | 'name'
      | 'presetProviderId'
      | 'logo'
      | 'logoSrc'
      | 'isEnabled'
      | 'settings'
      | 'defaultChatEndpoint'
      | 'endpointConfigs'
      | 'apiKeys'
    >
  > & {
    scope?: string
    inactiveEndpoints?: Partial<Record<EndpointType, { scope?: string; apiKeys?: Provider['apiKeys'] }>>
  }

export function catalogEndpoints(id: string) {
  const preset = registry.findProvider(id)
  return buildPersistedEndpointConfigs(preset?.endpointConfigs)
}

export function providerView(meta: ProviderMeta, configs: ModelConfig[]): Provider {
  const preset = registry.findProvider(meta.presetProviderId ?? meta.id)
  const base = catalogEndpoints(preset?.id ?? '')
  const endpointConfigs: NonNullable<Provider['endpointConfigs']> = {}
  for (const type of supported) {
    const stored = meta.endpointConfigs?.[type]
    const presetEndpoint = base?.[type]
    if (!stored && !presetEndpoint) continue
    endpointConfigs[type] = {
      ...presetEndpoint,
      ...stored,
      adapterFamily: presetEndpoint?.adapterFamily ?? inferAdapterFamily(type),
      dialect: { ...presetEndpoint?.dialect, ...stored?.dialect }
    }
  }
  const preferred = meta.defaultChatEndpoint ?? preset?.defaultChatEndpoint
  const defaultChatEndpoint =
    preferred && endpointConfigs[preferred] ? preferred : (supported.find((type) => endpointConfigs[type]) ?? chat)
  const settings = { ...meta.settings }
  const upstreams = { ...settings.openRouterUpstreams }
  for (const model of configs) {
    const only = model.provider?.only
    if (model.protocol === 'openRouter' && Array.isArray(only) && only.length === 1 && typeof only[0] === 'string') {
      upstreams[model.model] = only[0]
    }
  }
  if (Object.keys(upstreams).length) settings.openRouterUpstreams = upstreams
  return {
    id: meta.id,
    name: meta.name ?? preset?.name ?? meta.id,
    presetProviderId: meta.presetProviderId ?? preset?.id,
    logo: meta.logo,
    logoSrc: meta.logoSrc,
    authType: 'api-key',
    authMethods: ['api-key'],
    authOptional: preset?.authOptional ?? false,
    reportsActualCost: preset?.reportsActualCost ?? false,
    reportedCostCurrency: preset?.reportedCostCurrency,
    serverTools: preset?.serverTools,
    websites: preset?.metadata.website,
    modelListSource: preset?.modelListSource,
    supplementModelsFromRegistry: preset?.supplementModelsFromRegistry,
    fastMode: preset?.fastMode,
    defaultChatEndpoint,
    endpointConfigs,
    apiKeys: meta.apiKeys ?? [],
    isEnabled: meta.isEnabled ?? configs.length > 0,
    settings
  }
}

export type ModelMeta = Omit<UpdateModelDto, 'name' | 'contextWindow' | 'maxOutputTokens' | 'reasoning'> & {
  presetModelId?: string
}

function capabilities(
  base: ModelCapability[],
  override?: { force?: ModelCapability[]; add?: ModelCapability[]; remove?: ModelCapability[] }
) {
  if (override?.force?.length) return override.force
  return [...new Set([...base, ...(override?.add ?? [])])].filter((c) => !override?.remove?.includes(c))
}

export function projectModel(provider: Provider, modelId: string, meta: ModelMeta = {}, config?: ModelConfig): Model {
  const presetId = provider.presetProviderId ?? provider.id
  const override = registry.findOverride(presetId, modelId)
  const preset =
    registry.findModel(meta.presetModelId ?? override?.modelId ?? modelId) ??
    registry.findModel(modelId.split('/').at(-1)!)
  const type =
    meta.endpointTypes?.[0] ??
    (config
      ? (config.options?.openRouterProtocol ?? endpointType(config.protocol))
      : (provider.defaultChatEndpoint ?? chat))
  const protocol = config?.protocol ?? protocolOf(provider, type)
  const options = effortOptions({ protocol, model: modelId } as ModelConfig)
    .filter((o) => o.value && o.value !== 'pro')
    .map((o) => o.value as ReasoningEffort)
  const tags = new Set(meta.capabilities ?? capabilities(preset?.capabilities ?? [], override?.capabilities))
  if (
    !meta.capabilities &&
    options.length &&
    (preset?.reasoning || /^(?:deepseek\/deepseek-v4|(?:openai\/)?gpt-6|claude-|grok-)/.test(modelId))
  ) {
    tags.add('reasoning')
  }
  if (config) {
    for (const [key, active] of [
      ['image-recognition', config.vision],
      ['file-input', config.pdf],
      ['function-call', config.tools]
    ] as const) {
      if (active) tags.add(key)
      else tags.delete(key)
    }
  }
  const reasoning = tags.has('reasoning')
  const selected = options.find((value) => value === config?.effort)
  const prices = RuntimeModelPricingSchema.safeParse({ ...preset?.pricing, ...override?.pricing })
  const input = new Set(meta.inputModalities ?? preset?.inputModalities ?? ['text' as const])
  // The RS attachment encoder accepts text, images and PDF, even for broader catalog models.
  if (config) {
    input.delete('audio')
    input.delete('video')
    tags.delete('audio-recognition')
    tags.delete('video-recognition')
  }
  const tier = registry.findProvider(presetId)?.endpointConfigs?.[type]?.requestControls?.serviceTier
  if (tags.has('image-recognition')) input.add('image')
  else if (config) input.delete('image')
  const endpoints = [chat, responses, messages].filter(
    (t) => !!provider.endpointConfigs?.[t as EndpointType]
  ) as EndpointType[]
  return {
    id: config ? toModelId(config) : createUniqueModelId(provider.id, modelId),
    providerId: provider.id,
    apiModelId: modelId,
    presetModelId: meta.presetModelId ?? preset?.id ?? null,
    imageGeneration: preset?.imageGeneration,
    name: config?.name ?? override?.name ?? preset?.name ?? modelId,
    family: preset?.family,
    group: meta.group ?? (modelId.includes('/') ? modelId.split('/')[0] : (preset?.ownedBy ?? provider.name)),
    ownedBy: override?.ownedBy ?? preset?.ownedBy,
    description: meta.description ?? preset?.description,
    capabilities: [...tags],
    inputModalities: [...input],
    outputModalities: meta.outputModalities ?? preset?.outputModalities ?? ['text'],
    endpointTypes: meta.endpointTypes ?? [type],
    availableChatEndpoints: endpoints,
    supportsStreaming: meta.supportsStreaming ?? true,
    contextWindow: config?.contextWindow ?? preset?.contextWindow,
    maxInputTokens: meta.maxInputTokens ?? preset?.maxInputTokens,
    maxOutputTokens: config?.maxTokens ?? preset?.maxOutputTokens,
    hasCustomMaxOutputTokens: config?.protocol === 'openRouter' ? config.maxTokens != null : undefined,
    supportsFastMode: override?.supportsFastMode,
    requestControls: tier
      ? {
          serviceTier: {
            default: tier.default,
            options: override?.requestControls?.serviceTier?.options ?? tier.options,
            values: tier.wire.values
          }
        }
      : undefined,
    parameterSupport: projectModelParameterSupport(meta.parameterSupport ?? preset?.parameterSupport),
    pricing: meta.pricing ?? (prices.success ? prices.data : undefined),
    hasCustomPricing: !!meta.pricing,
    isEnabled: meta.isEnabled ?? true,
    isHidden: meta.isHidden ?? false,
    isDeprecated: meta.isDeprecated,
    notes: meta.notes,
    proModeHarness: meta.proModeHarness ?? undefined,
    userDefaultReasoningEffort: selected,
    reasoning: reasoning
      ? {
          controls: preset?.reasoning?.controls ?? (options.length ? [{ kind: 'effort', values: options }] : []),
          selectableEfforts: options,
          defaultEffort: selected ?? preset?.reasoning?.defaultEffort,
          summaryOptions: type === responses ? ['auto', 'concise', 'detailed'] : undefined
        }
      : undefined
  }
}

export function modelMetadata(dto: CreateModelDto | UpdateModelDto): ModelMeta {
  const modelFields = ['name', 'contextWindow', 'maxOutputTokens', 'reasoning'] as const
  return 'providerId' in dto ? omit(dto, [...modelFields, 'providerId', 'modelId']) : omit(dto, modelFields)
}
