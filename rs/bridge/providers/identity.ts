import type { EndpointType, UniqueModelId } from '@shared/data/types/model'
import type { Provider } from '@shared/data/types/provider'
import { formatApiHost } from '@shared/utils/api/format'

import { addressError } from '../../src/settings/providers'
import type { ModelConfig, Protocol } from '../../src/types'

export const chat = 'openai-chat-completions'
export const responses = 'openai-responses'
export const messages = 'anthropic-messages'
export const images = ['openai-image-generation', 'openai-image-edit'] as const
export const supported = [chat, responses, messages, ...images] as const

export const providerIds: Record<Protocol, string> = {
  openRouter: 'openrouter',
  deepSeek: 'deepseek',
  responses: 'openai',
  anthropic: 'anthropic',
  xai: 'grok',
  chat: 'new-api'
}

type ModelIdentity = Pick<ModelConfig, 'id' | 'model' | 'protocol'>
export function toModelId(config: ModelIdentity): UniqueModelId {
  const scoped = config.id.match(/^rs-provider\/[^/]+\/(.+::.+)$/)
  if (scoped) return scoped[1] as UniqueModelId
  if (config.id.includes('::')) return config.id as UniqueModelId
  // Earlier RS versions used a UUID for each user-defined configuration, including preset clones.
  const custom = config.protocol === 'chat' || /^[a-f\d]{8}-(?:[a-f\d]{4}-){3}[a-f\d]{12}$/i.test(config.id)
  const provider = custom ? 'rs-' + config.id : providerIds[config.protocol]
  return `${provider}::${config.model}`
}

export function scopeOf(id: string) {
  return id.match(/^rs-provider\/([^/]+)\//)?.[1]
}

export function providerId(config: ModelIdentity) {
  return toModelId(config).split('::')[0]
}

export function scopedId(scope: string | undefined, id: UniqueModelId) {
  return scope ? 'rs-provider/' + scope + '/' + id : id
}

export function endpointType(protocol: Protocol): EndpointType {
  return protocol === 'anthropic' ? messages : protocol === 'responses' || protocol === 'xai' ? responses : chat
}

export function protocolOf(provider: Provider, type: EndpointType): Protocol {
  const preset = provider.presetProviderId ?? provider.id
  if (images.some((candidate) => candidate === type)) {
    const primary = provider.defaultChatEndpoint ?? chat
    return images.some((candidate) => candidate === primary) ? 'chat' : protocolOf(provider, primary)
  }
  if (preset === 'openrouter') return 'openRouter'
  if (type === messages) return 'anthropic'
  if (type === responses) return preset === 'grok' ? 'xai' : 'responses'
  if (type !== chat) throw new Error('此接口暂不支持文本对话')
  return preset === 'deepseek' ? 'deepSeek' : 'chat'
}

export function checkedAddress(value: string): string {
  // A lone final # suppresses the original renderer’s automatic version suffix.
  const plain = value.replace(/#$/, '')
  const reason = addressError(plain)
  if (reason) throw new Error(reason)
  return new URL(plain).href.replace(/\/+$/, '')
}

// The original catalog stores the server root. RS transports expect a versioned API base.
export function apiBase(provider: Provider, type: EndpointType) {
  const primary = provider.defaultChatEndpoint ?? chat
  const value =
    provider.endpointConfigs?.[type]?.baseUrl ||
    (images.some((candidate) => candidate === type) ? provider.endpointConfigs?.[primary]?.baseUrl : '')
  const url = checkedAddress(value ?? '')
  const protocol = protocolOf(provider, type)
  if (
    value?.endsWith('#') ||
    protocol === 'deepSeek' ||
    /\/(chat\/completions|messages|responses|images\/(generations|edits))$/.test(url)
  )
    return url
  return formatApiHost(url)
}
