import type { ModelConfig, Protocol } from '../types'

export const PROTOCOLS: Record<Protocol, string> = {
  chat: 'OpenAI 兼容聊天',
  openRouter: 'OpenRouter',
  deepSeek: 'DeepSeek',
  responses: 'OpenAI Responses',
  anthropic: 'Anthropic Messages',
  xai: 'xAI Responses'
}

export const BASE_URLS: Record<Protocol, string> = {
  chat: '',
  openRouter: 'https://openrouter.ai/api/v1',
  deepSeek: 'https://api.deepseek.com',
  responses: 'https://api.openai.com/v1',
  anthropic: 'https://api.anthropic.com/v1',
  xai: 'https://api.x.ai/v1'
}

const NAMES = {
  deepSeek: '深度求索',
  openRouter: 'OpenRouter',
  anthropic: 'Anthropic',
  responses: 'OpenAI',
  xai: 'Grok',
  chat: 'OpenAI 兼容'
}
const ORDER = Object.keys(NAMES)

export function addressError(address: string, proxy = false) {
  try {
    const url = new URL(address)
    if (url.username || url.password || /[?#]/.test(address)) {
      return '地址不能包含账号、密码、查询参数或片段。'
    }
    if (proxy && !/^(?:https?|socks4a?|socks5h?):\/\/[^/]+\/?$/i.test(address)) {
      return '代理仅支持 HTTP、HTTPS 和 SOCKS，地址不能带路径。'
    }
    if (
      url.hostname &&
      url.port !== '0' &&
      !/[\\\s\p{Cc}]/u.test(address) &&
      /^[a-z0-9]+:\/\/[^/]/i.test(address) &&
      (proxy || ['https:', 'http:'].includes(url.protocol))
    )
      return ''
  } catch {
    // URL parser errors may contain private input.
  }
  return proxy ? '请检查代理地址。' : '请填写完整的 HTTP 或 HTTPS 接口地址。'
}

export interface Service {
  name: string
  protocol: Protocol
  address?: string
  models: ModelConfig[]
}

export function serviceAddress(endpoint: string) {
  return addressError(endpoint) ? undefined : new URL(endpoint).href.replace(/\/+$/, '')
}

export function services(models: ModelConfig[], editing: ReadonlyMap<string, string>) {
  const result = new Map<string, Service>()
  for (const model of models) {
    const { protocol, endpoint, id } = model
    const address = serviceAddress(endpoint)
    // A partial URL can temporarily match another service while typing or pasting.
    const key = JSON.stringify([protocol, address, editing.get(id) ?? (address ? null : id)])
    const group = result.get(key)
    if (group) {
      group.models.push(model)
    } else {
      const label = NAMES[protocol]
      const target = address?.replace(/^https:\/\//, '')
      const name = target && address !== BASE_URLS[protocol] ? label + ' · ' + target : label
      result.set(key, { name, protocol, address, models: [model] })
    }
  }
  return Array.from(result.values()).sort((a, b) => ORDER.indexOf(a.protocol) - ORDER.indexOf(b.protocol))
}
