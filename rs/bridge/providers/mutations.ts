import type { OrderRequest } from '@shared/data/api/schemas/_endpointHelpers'
import type { CreateModelDto, UpdateModelDto } from '@shared/data/api/schemas/models'
import type { CreateProviderDto, UpdateProviderDto } from '@shared/data/api/schemas/providers'
import { createUniqueModelId, type EndpointType, type Model } from '@shared/data/types/model'
import { ProviderSettingsSchema, type Provider } from '@shared/data/types/provider'

import type { ModelConfig } from '../../src/types'
import { modelMetadata, presets, projectModel } from './catalog'
import {
  apiBase,
  chat,
  checkedAddress,
  protocolOf,
  providerId,
  scopedId,
  scopeOf,
  supported,
  toModelId
} from './identity'
import {
  config,
  configs,
  metadata,
  model,
  provider,
  providerOrder,
  replaceKeys,
  transact,
  updateHeaders,
  type State
} from './state'

function checkEndpoints(endpoints: Provider['endpointConfigs']) {
  for (const value of Object.values(endpoints ?? {})) {
    if (value?.baseUrl) checkedAddress(value.baseUrl)
  }
}

function checkPrimary(provider: Provider, requested?: EndpointType) {
  if (requested && (requested !== provider.defaultChatEndpoint || !provider.endpointConfigs?.[requested]?.baseUrl))
    throw new Error('首选协议不可用，请选择已配置的接口地址')
}

function mergeSettings(previous: unknown, patch: unknown): unknown {
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return patch
  const result: Record<string, unknown> = previous && typeof previous === 'object' ? { ...previous } : {}
  for (const [key, value] of Object.entries(patch)) {
    if (key === '__proto__' || key === 'constructor' || key === 'prototype') throw new Error('设置字段无效')
    if (value === null) delete result[key]
    else result[key] = mergeSettings(result[key], value)
  }
  return result
}

function providerSettings(previous: unknown, patch: unknown) {
  const result = ProviderSettingsSchema.safeParse(mergeSettings(previous, patch))
  if (!result.success) throw new Error('供应商参数无效')
  delete result.data.extraHeaders
  return result.data
}

export async function createProvider(s: State, dto: CreateProviderDto) {
  const id = dto.providerId
  if (!/^[a-zA-Z0-9._-]+$/.test(id) || id in s.extra.providers || presets.includes(id))
    throw new Error('供应商标识无效或已存在')
  if (dto.authConfig && dto.authConfig.type !== 'api-key') throw new Error('仅支持 API 密钥认证')
  checkEndpoints(dto.endpointConfigs)
  s.extra.order = [id, ...providerOrder(s)]
  s.extra.providers[id] = {
    id,
    name: dto.name,
    presetProviderId: dto.presetProviderId,
    scope: crypto.randomUUID(),
    logo: dto.logo?.key,
    endpointConfigs: dto.endpointConfigs,
    defaultChatEndpoint: dto.defaultChatEndpoint,
    isEnabled: false,
    settings: providerSettings({}, dto.providerSettings ?? {})
  }
  checkPrimary(provider(s, id), dto.defaultChatEndpoint)
  await updateHeaders(s, id, dto.providerSettings?.extraHeaders)
  if (dto.apiKeys?.length) await replaceKeys(s, id, dto.apiKeys)
  return provider(s, id)
}

function setUpstream(m: ModelConfig, name?: string | null) {
  const other = { ...m.provider }
  delete other.order
  delete other.only
  delete other.allow_fallbacks
  m.provider = name
    ? { ...other, order: [name], only: [name], allow_fallbacks: false }
    : Object.keys(other).length
      ? other
      : null
}

function route(provider: Provider, type: EndpointType, original?: ModelConfig) {
  const protocol = protocolOf(provider, type)
  const options = { ...original?.options }
  if (protocol === 'openRouter' && (type === 'openai-responses' || type === 'anthropic-messages')) {
    options.openRouterProtocol = type
  } else {
    delete options.openRouterProtocol
  }
  return { protocol, endpoint: apiBase(provider, type), options: Object.keys(options).length ? options : undefined }
}

export async function updateProvider(s: State, id: string, patch: UpdateProviderDto) {
  const old = provider(s, id)
  const { providerSettings: delta, authConfig, ...fields } = patch
  if (authConfig && authConfig.type !== 'api-key') throw new Error('仅支持 API 密钥认证')
  checkEndpoints(fields.endpointConfigs)
  const meta = (s.extra.providers[id] = { ...metadata(s, id), ...fields })
  if (delta) meta.settings = providerSettings(meta.settings, delta)
  const next = provider(s, id)
  checkPrimary(next, fields.defaultChatEndpoint)
  const primary = next.defaultChatEndpoint ?? chat
  const previous = old.defaultChatEndpoint ?? chat
  const current = configs(s, id)
  const changed = new Set<EndpointType>(
    supported.filter((type) => {
      const before = old.endpointConfigs?.[type]?.baseUrl
      const after = next.endpointConfigs?.[type]?.baseUrl
      return before !== after && (!before || !after || apiBase(old, type) !== apiBase(next, type))
    })
  )
  const primaryChanged = primary !== previous || changed.has(primary)
  // Switching between configured endpoints preserves both accounts. Replacing a URL retires its account.
  const scopes = { ...meta.inactiveEndpoints }
  if (primary !== previous) scopes[previous] = { scope: meta.scope, apiKeys: meta.apiKeys }
  for (const type of changed) {
    if (next.endpointConfigs?.[type]?.baseUrl) scopes[type] = { scope: crypto.randomUUID(), apiKeys: [] }
    else delete scopes[type]
  }
  if (primaryChanged) {
    const target = route(next, primary)
    const saved = scopes[primary]
    const same =
      !changed.has(primary) &&
      current.find((m) => m.protocol === target.protocol && checkedAddress(m.endpoint) === target.endpoint)
    meta.scope = saved ? saved.scope : same ? scopeOf(same.id) : crypto.randomUUID()
    meta.apiKeys = saved?.apiKeys ?? []
    delete scopes[primary]
  }
  if (Object.keys(scopes).length) meta.inactiveEndpoints = scopes
  else delete meta.inactiveEndpoints
  for (const m of current) {
    const uid = toModelId(m)
    const type = s.extra.models[uid]?.endpointTypes?.[0] ?? primary
    if ((primaryChanged && type === primary) || changed.has(type)) {
      const scope = type === primary ? meta.scope : scopes[type]?.scope
      const updated = { ...m, id: scopedId(scope, uid), ...route(next, type, m) }
      if (updated.protocol !== 'openRouter') updated.provider = null
      if (m.id === s.settings.defaultModel) s.settings.defaultModel = updated.id
      Object.assign(m, updated)
    }
    const upstreams = delta?.openRouterUpstreams
    if (m.protocol === 'openRouter' && (upstreams === null || (upstreams && Object.hasOwn(upstreams, m.model)))) {
      setUpstream(m, upstreams?.[m.model])
      if (meta.settings?.openRouterUpstreams) delete meta.settings.openRouterUpstreams[m.model]
    }
  }
  await updateHeaders(s, id, delta?.extraHeaders)
  return provider(s, id)
}

export function removeProvider(s: State, id: string) {
  metadata(s, id)
  if (presets.includes(id)) throw new Error('内置供应商可以停用，不能删除')
  removeModels(s, configs(s, id).map(toModelId))
  delete s.extra.providers[id]
  s.extra.order = s.extra.order.filter((item) => item !== id)
}

export function reorder(s: State, moves: { id: string; anchor: OrderRequest }[]) {
  const order = providerOrder(s)
  for (const { id, anchor } of moves) {
    if (!order.includes(id)) throw new Error('找不到要移动的供应商')
    order.splice(order.indexOf(id), 1)
    if ('position' in anchor) order.splice(anchor.position === 'first' ? 0 : order.length, 0, id)
    else {
      const pos = order.indexOf('before' in anchor ? anchor.before : anchor.after)
      if (pos < 0) throw new Error('供应商位置无效')
      order.splice('before' in anchor ? pos : pos + 1, 0, id)
    }
  }
  s.extra.order = order
}

function setCapabilities(cfg: ModelConfig, tags: Model['capabilities'], inputs?: Model['inputModalities']) {
  cfg.tools = tags.includes('function-call')
  cfg.vision = tags.includes('image-recognition') || !!inputs?.includes('image')
  cfg.pdf = tags.includes('file-input') && cfg.protocol !== 'deepSeek' && cfg.protocol !== 'xai'
}

function routeScope(s: State, id: string, type: EndpointType, route: Pick<ModelConfig, 'protocol' | 'endpoint'>) {
  const same = configs(s, id).find(
    (m) => m.protocol === route.protocol && checkedAddress(m.endpoint) === route.endpoint
  )
  if (same) return scopeOf(same.id)
  const meta = metadata(s, id)
  const inactive = meta.inactiveEndpoints?.[type]
  return inactive ? inactive.scope : (meta.scope ?? crypto.randomUUID())
}

export function createModel(s: State, dto: CreateModelDto) {
  const p = provider(s, dto.providerId)
  const unique = createUniqueModelId(p.id, dto.modelId)
  if (s.settings.models.some((m) => toModelId(m) === unique)) throw new Error('此供应商下的模型已存在')
  const meta = (s.extra.providers[p.id] ??= metadata(s, p.id))
  if (!configs(s, p.id).length) meta.scope ??= crypto.randomUUID()
  const details = (s.extra.models[unique] = modelMetadata(dto))
  const base = projectModel(p, dto.modelId, details)
  const raw = dto.modelId
  const type = dto.endpointTypes?.[0] ?? p.defaultChatEndpoint ?? chat
  const destination = route(p, type)
  const cfg: ModelConfig = {
    id: scopedId(routeScope(s, p.id, type, destination), unique),
    name: dto.name?.trim() || base.name,
    model: raw,
    ...destination,
    maxTokens: dto.maxOutputTokens ?? null,
    contextWindow: dto.contextWindow ?? base.contextWindow ?? null,
    temperature: null,
    effort: dto.reasoning?.defaultEffort ?? null,
    provider: null,
    tools: false,
    vision: false,
    pdf: false,
    retries: 0,
    maxToolRounds: 100
  }
  setCapabilities(cfg, base.capabilities, dto.inputModalities)
  if (cfg.protocol === 'openRouter' && p.settings.openRouterUpstreams?.[raw])
    setUpstream(cfg, p.settings.openRouterUpstreams[raw])
  s.settings.models.push(cfg)
  return model(s, cfg)
}

export function updateModel(s: State, id: string, patch: UpdateModelDto) {
  const cfg = config(s, id)
  const uid = toModelId(cfg)
  const p = provider(s, providerId(cfg))
  const details = (s.extra.models[uid] = { ...s.extra.models[uid], ...modelMetadata(patch) })
  if (patch.name !== undefined) cfg.name = patch.name.trim() || cfg.model
  if (patch.contextWindow !== undefined) cfg.contextWindow = patch.contextWindow
  if (patch.maxOutputTokens !== undefined) cfg.maxTokens = patch.maxOutputTokens
  if (patch.reasoning?.defaultEffort !== undefined) cfg.effort = patch.reasoning.defaultEffort
  if (patch.endpointTypes) {
    const type = details.endpointTypes?.[0] ?? p.defaultChatEndpoint ?? chat
    const target = route(p, type, cfg)
    if (target.protocol !== cfg.protocol || target.endpoint !== checkedAddress(cfg.endpoint)) {
      const previousId = cfg.id
      cfg.id = scopedId(routeScope(s, p.id, type, target), uid)
      if (s.settings.defaultModel === previousId) s.settings.defaultModel = cfg.id
    }
    Object.assign(cfg, target)
    if (cfg.protocol !== 'openRouter') cfg.provider = null
  }
  if (patch.capabilities) setCapabilities(cfg, patch.capabilities, details.inputModalities)
  if (patch.inputModalities && !patch.capabilities) cfg.vision = patch.inputModalities.includes('image')
  return model(s, cfg)
}

export function removeModels(s: State, ids: string[]) {
  const rows = new Set(ids.map((id) => config(s, id)))
  for (const row of rows) {
    if (row.id === s.settings.defaultModel) throw new Error('该模型正作为默认模型使用，请先更改默认模型')
    delete s.extra.models[toModelId(row)]
  }
  s.settings.models = s.settings.models.filter((m) => !rows.has(m))
}

export function syncMetadata(id: string, items: Partial<Model>[]) {
  return transact((s) => {
    const incoming = new Map(items.map((item) => [item.apiModelId, item]))
    for (const row of configs(s, id)) {
      const remote = incoming.get(row.model)
      if (!remote) continue
      const key = toModelId(row)
      const meta = (s.extra.models[key] ??= {})
      if (!meta.capabilities && remote.capabilities) {
        meta.capabilities = remote.capabilities
        setCapabilities(row, remote.capabilities, remote.inputModalities)
      }
      meta.maxInputTokens ??= remote.maxInputTokens
      meta.pricing ??= remote.pricing
      row.contextWindow ??= remote.contextWindow ?? null
    }
  })
}
