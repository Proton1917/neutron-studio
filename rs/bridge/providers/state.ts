import { invoke } from '@tauri-apps/api/core'

import type { Model, UniqueModelId } from '@shared/data/types/model'
import { createUniqueModelId } from '@shared/data/types/model'
import type { ApiKeyEntry, Provider } from '@shared/data/types/provider'

import type { ModelConfig } from '../../src/types'
import type { Bridge } from '../contract'
import { copyForIpc } from '../preferences/cache'
import { read, write } from '../records'
import { catalogEndpoints, presets, projectModel, providerView, type ModelMeta, type ProviderMeta } from './catalog'
import {
  apiBase,
  chat,
  checkedAddress,
  endpointType,
  protocolOf,
  providerId,
  providerIds,
  scopedId,
  scopeOf,
  toModelId
} from './identity'

interface Settings {
  models: ModelConfig[]
  defaultModel: string
  proxy: string | null
}
interface Extras {
  providers: Record<string, ProviderMeta>
  models: Record<string, ModelMeta>
  order: string[]
}
export interface State {
  settings: Settings
  extra: Extras
}

let ready: Promise<State> | undefined
let writes = Promise.resolve()
let editingCredentials = false
const editingMessage = '正在更新供应商密钥，请完成当前操作后重试'
let connection: Bridge

export function initialize(bridge: Bridge) {
  connection = bridge
  ready = undefined
}

function modelEndpoint(extra: Extras, model: ModelConfig) {
  return (
    extra.models[toModelId(model)]?.endpointTypes?.[0] ??
    model.options?.openRouterProtocol ??
    endpointType(model.protocol)
  )
}

async function load(): Promise<State> {
  const [settings, stored] = await Promise.all([
    invoke<Settings>('get_settings'),
    read<Extras>('providers', 'metadata')
  ])
  const extra: Extras = stored ?? { providers: {}, models: {}, order: [] }
  const seen = new Set<string>()
  const checks: Promise<boolean>[] = []
  for (const model of settings.models) {
    const id = providerId(model)
    const type = modelEndpoint(extra, model)
    const meta = (extra.providers[id] ??= { id })
    if (!presets.includes(id) && !meta.name) {
      meta.name = new URL(model.endpoint).host
      meta.presetProviderId = providerIds[model.protocol]
    }
    const preset = catalogEndpoints(meta.presetProviderId ?? id)?.[type]
    const existing = meta.endpointConfigs?.[type]?.baseUrl ?? preset?.baseUrl
    if (!existing || apiBase(providerView(meta, []), type) !== model.endpoint.replace(/\/+$/, '')) {
      meta.endpointConfigs = {
        ...meta.endpointConfigs,
        [type]: { ...meta.endpointConfigs?.[type], baseUrl: model.endpoint }
      }
    }
    if (!meta.defaultChatEndpoint && !presets.includes(id)) meta.defaultChatEndpoint = type
    if (seen.has(id) || type !== providerView(meta, []).defaultChatEndpoint) continue
    seen.add(id)
    meta.scope ??= scopeOf(model.id)
    // For pre-bridge profiles, check only the Keychain item's existence at boot.
    if (meta.apiKeys === undefined)
      checks.push(
        invoke<boolean>('has_api_key', { model }).then((present) => {
          if (present) meta.apiKeys = [{ id: 'primary', isEnabled: true }]
          return present
        })
      )
  }
  // Metadata is optional at startup. Resolve actual credentials only in the native request path.
  const owner = connection
  void Promise.allSettled(checks).then((results) => {
    if (connection === owner && results.some((result) => result.status === 'fulfilled' && result.value))
      owner.changed([{ endpoint: '/providers', kind: 'projection' }, { endpoint: '/providers/:providerId' }])
  })
  return { settings, extra }
}

export async function state() {
  if (!editingCredentials) await writes
  return (ready ??= load())
}

export function configs(s: State, id: string) {
  return s.settings.models.filter((m) => providerId(m) === id)
}

export function metadata(s: State, id: string): ProviderMeta {
  if (Object.hasOwn(s.extra.providers, id)) return s.extra.providers[id]
  if (!presets.includes(id)) throw new Error('找不到供应商')
  return { id }
}

export function provider(s: State, id: string) {
  return providerView(metadata(s, id), configs(s, id))
}

export function providerOrder(s: State) {
  return [...new Set([...s.extra.order, ...presets, ...Object.keys(s.extra.providers)])]
}

function findConfig(s: State, id: string) {
  return s.settings.models.find((m) => m.id === id || toModelId(m) === id)
}

export function config(s: State, id: string) {
  const result = findConfig(s, id)
  if (!result) throw new Error('找不到模型，请检查供应商和模型设置')
  return result
}

export function model(s: State, cfg: ModelConfig, owner = provider(s, providerId(cfg))): Model {
  return projectModel(owner, cfg.model, s.extra.models[toModelId(cfg)], cfg)
}

export function providerConfig(s: State, id: string, modelId?: string): ModelConfig {
  const p = provider(s, id)
  const type = p.defaultChatEndpoint ?? chat
  const protocol = protocolOf(p, type)
  const endpoint = apiBase(p, type)
  const original = checkedAddress(p.endpointConfigs?.[type]?.baseUrl ?? '')
  const rows = configs(s, id)
  const found = modelId
    ? rows.find((m) => m.model === modelId || toModelId(m) === modelId)
    : (rows.find((m) => m.protocol === protocol && checkedAddress(m.endpoint) === endpoint) ??
      rows.find(
        (m) => m.protocol === protocol && modelEndpoint(s.extra, m) === type && checkedAddress(m.endpoint) === original
      ))
  if (found) return found
  const raw = modelId ?? 'pending'
  const scope = metadata(s, id).scope ?? crypto.randomUUID()
  return {
    id: scopedId(scope, createUniqueModelId(id, raw)),
    name: raw,
    model: raw,
    protocol,
    endpoint,
    temperature: null,
    maxTokens: null,
    contextWindow: null,
    effort: null,
    provider: null,
    tools: true,
    vision: false,
    pdf: false,
    retries: 0,
    maxToolRounds: 100
  }
}

export async function keyViews(s: State, id: string): Promise<ApiKeyEntry[]> {
  const meta = metadata(s, id)
  if (!meta.scope && !configs(s, id).length) return []
  return invoke('provider_keys', { model: providerConfig(s, id) })
}

export const credentials = {
  async key(providerId: string, id: string) {
    const model = await getProviderConfig(providerId)
    const value = await invoke<string>('reveal_provider_key', { model, id })
    if ((await getProviderConfig(providerId)).id !== model.id) throw new Error('供应商地址已变更，请重试')
    return value
  },
  async headers(providerId: string, reveal: boolean) {
    const s = await state()
    if (!metadata(s, providerId).scope && !configs(s, providerId).length) return {}
    const model = providerConfig(s, providerId)
    const values = await invoke<Record<string, string>>('provider_headers', { model, reveal })
    if ((await getProviderConfig(providerId)).id !== model.id) throw new Error('供应商地址已变更，请重试')
    return values
  }
}

export async function updateHeaders(s: State, id: string, patch?: Record<string, string | null> | null) {
  if (patch === undefined || (patch && !Object.keys(patch).length)) return
  const model = providerConfig(s, id)
  metadata(s, id).scope ??= scopeOf(model.id)
  try {
    await invoke('update_provider_headers', { model, patch })
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error)
    if (Object.values(patch ?? {}).some((value) => value && reason.includes(value)))
      throw new Error('RS 钥匙串未能保存请求头')
    throw error
  }
}

export async function replaceKeys(s: State, id: string, keys: ApiKeyEntry[]): Promise<void> {
  const meta = (s.extra.providers[id] ??= metadata(s, id))
  const target = providerConfig(s, id)
  meta.scope ??= scopeOf(target.id)
  const views = await invoke<ApiKeyEntry[]>('update_provider_keys', {
    model: target,
    keys: keys.map(({ id, key, label, isEnabled }) => ({ id, key, label, isEnabled }))
  }).catch((error: unknown) => {
    const reason = error instanceof Error ? error.message : String(error)
    if (keys.some(({ key }) => reason.includes(key))) throw new Error('RS 钥匙串未能保存密钥')
    throw error
  })
  meta.apiKeys = views.map(({ id, isEnabled }) => ({ id, isEnabled }))
}

export function transact<T>(apply: (s: State) => T | Promise<T>, credentials = false): Promise<T> {
  if (editingCredentials) return Promise.reject(new Error(editingMessage))
  if (credentials) editingCredentials = true
  const pending = writes.then(async () => {
    const current = await (ready ??= load())
    const next = copyForIpc(current)
    const result = await apply(next)
    const changedSettings = JSON.stringify(current.settings) !== JSON.stringify(next.settings)
    const changedMeta = JSON.stringify(current.extra) !== JSON.stringify(next.extra)
    if (changedSettings) next.settings = await invoke<Settings>('save_settings', { settings: next.settings })
    try {
      if (changedMeta) await write('providers', 'metadata', next.extra)
    } catch (error) {
      if (changedSettings) await invoke('save_settings', { settings: current.settings })
      throw error
    }
    ready = Promise.resolve(next)
    connection?.changed([
      { endpoint: '/providers', kind: 'membership' },
      { endpoint: '/providers', kind: 'projection' },
      { endpoint: '/providers/:providerId' },
      { endpoint: '/providers/:providerId/api-keys' },
      { endpoint: '/models', kind: 'membership' },
      { endpoint: '/models', kind: 'projection' },
      { endpoint: '/models/:uniqueModelId*' }
    ])
    return result
  })
  writes = pending.then(
    () => {},
    () => {}
  )
  return credentials
    ? pending.finally(() => {
        editingCredentials = false
      })
    : pending
}

export async function getModelConfig(id: string) {
  if (editingCredentials) throw new Error(editingMessage)
  return copyForIpc(config(await state(), id))
}
export async function resolveConfiguredModel(id: string | null) {
  if (editingCredentials) throw new Error(editingMessage)
  const s = await state()
  const cfg = findConfig(s, id ?? s.settings.defaultModel)
  if (!cfg) return
  const target = provider(s, providerId(cfg))
  return {
    config: cfg,
    model: model(s, cfg, target),
    provider: target
  }
}
export async function getProviderConfig(providerId: string, modelId?: string) {
  if (editingCredentials) throw new Error(editingMessage)
  return copyForIpc(providerConfig(await state(), providerId, modelId))
}
export async function getDefaultModelId(): Promise<UniqueModelId> {
  const s = await state()
  return toModelId(config(s, s.settings.defaultModel))
}
export function setDefaultModelId(id: string) {
  return transact((s) => {
    s.settings.defaultModel = config(s, id).id
  })
}
export async function getProxy() {
  return (await state()).settings.proxy
}
export function setProxy(proxy: string | null) {
  return transact((s) => {
    s.settings.proxy = proxy
  })
}
export async function listProviders() {
  const s = await state()
  return providerOrder(s).map((id) => provider(s, id))
}
export async function listModels() {
  const s = await state()
  return s.settings.models.map((m) => model(s, m))
}
export async function getProvider(id: string): Promise<Provider> {
  return provider(await state(), id)
}
export async function getModel(id: string): Promise<Model> {
  const s = await state()
  return model(s, config(s, id))
}
export function setProviderLogo(id: string, logo?: string, logoSrc?: string) {
  return transact((s) => {
    s.extra.providers[id] = { ...metadata(s, id), logo, logoSrc }
    return provider(s, id)
  })
}
