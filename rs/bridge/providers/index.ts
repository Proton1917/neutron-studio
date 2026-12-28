import { OrderBatchRequestSchema, OrderRequestSchema } from '@shared/data/api/schemas/_endpointHelpers'
import {
  BulkUpdateModelsSchema,
  CreateModelsSchema,
  DeleteModelsQuerySchema,
  ListModelsQuerySchema,
  ReconcileProviderModelsSchema,
  ResolveProviderModelsQuerySchema,
  UpdateModelSchema
} from '@shared/data/api/schemas/models'
import {
  AddProviderApiKeySchema,
  CreateProviderSchema,
  ListProviderApiKeysQuerySchema,
  ListProvidersQuerySchema,
  ProviderPresetQuerySchema,
  ReplaceProviderApiKeysSchema,
  UpdateApiKeySchema,
  UpdateProviderSchema
} from '@shared/data/api/schemas/providers'
import type { DataRequest } from '@shared/data/api/types'
import { parseUniqueModelId } from '@shared/data/types/model'

import type { Bridge } from '../contract'
import { getPreference } from '../preferences'
import { catalogEndpoints, projectModel, registry } from './catalog'
import { toModelId } from './identity'
import {
  createModel,
  createProvider,
  removeModels,
  removeProvider,
  reorder,
  updateModel,
  updateProvider
} from './mutations'
import {
  configs,
  credentials,
  getModel,
  getProvider,
  initialize,
  keyViews,
  listModels,
  listProviders,
  model,
  provider,
  replaceKeys,
  state,
  transact
} from './state'

export { syncMetadata } from './mutations'
export {
  getDefaultModelId,
  getModel,
  getModelConfig,
  getProvider,
  getProviderConfig,
  getProxy,
  listModels,
  listProviders,
  resolveConfiguredModel,
  setDefaultModelId,
  setProviderLogo,
  setProxy
} from './state'

function parse<T>(
  schema: { safeParse(value: unknown): { success: true; data: T } | { success: false } },
  input: unknown
): T {
  const parsed = schema.safeParse(input)
  if (!parsed.success) throw new Error('供应商或模型参数无效，请检查输入')
  return parsed.data
}

async function models({ method, body, params }: DataRequest, item?: string) {
  if (item) {
    if (method === 'GET') return getModel(item)
    if (method === 'PATCH') return transact((s) => updateModel(s, item, parse(UpdateModelSchema, body)))
    if (method === 'DELETE') return transact((s) => removeModels(s, [item]))
  } else {
    if (method === 'GET') {
      const q = parse(ListModelsQuerySchema, params ?? {})
      return (await listModels()).filter(
        (m) =>
          (!q.providerId || m.providerId === q.providerId) &&
          (q.enabled === undefined || m.isEnabled === q.enabled) &&
          (!q.capability || m.capabilities.includes(q.capability))
      )
    }
    if (method === 'POST') return transact((s) => parse(CreateModelsSchema, body).map((dto) => createModel(s, dto)))
    if (method === 'PATCH')
      return transact((s) =>
        parse(BulkUpdateModelsSchema, body).map((row) => updateModel(s, row.uniqueModelId, row.patch))
      )
    if (method === 'DELETE') return transact((s) => removeModels(s, parse(DeleteModelsQuerySchema, params).ids))
  }
  throw new Error('不支持的模型操作')
}

async function apiKeys({ method, body, params }: DataRequest, id: string, keyId?: string) {
  if (method === 'GET' && !keyId) {
    const q = parse(ListProviderApiKeysQuerySchema, params ?? {})
    const keys = await keyViews(await state(), id)
    return { keys: q.enabled ? keys.filter((k) => k.isEnabled) : keys }
  }
  return transact(async (s) => {
    if (!keyId && method === 'PUT') {
      await replaceKeys(s, id, parse(ReplaceProviderApiKeysSchema, body).keys)
      return provider(s, id)
    }
    const keys = await keyViews(s, id)
    if (!keyId && method === 'POST') {
      await replaceKeys(s, id, [
        ...keys,
        { id: crypto.randomUUID(), isEnabled: true, ...parse(AddProviderApiKeySchema, body) }
      ])
    } else if (keyId && (method === 'DELETE' || method === 'PATCH')) {
      if (!keys.some((k) => k.id === keyId)) throw new Error('密钥已不存在，请刷新后重试')
      const next =
        method === 'DELETE'
          ? keys.filter((k) => k.id !== keyId)
          : keys.map((k) => (k.id === keyId ? { ...k, ...parse(UpdateApiKeySchema, body) } : k))
      await replaceKeys(s, id, next)
    } else throw new Error('不支持的密钥操作')
    return provider(s, id)
  }, true)
}

async function providers(request: DataRequest & { readDeadline?: number }, id?: string, path?: string) {
  const { method, body, params } = request
  if (!id) {
    if (method === 'GET') {
      const { enabled } = parse(ListProvidersQuerySchema, params ?? {})
      return (await listProviders()).filter((p) => enabled === undefined || p.isEnabled === enabled)
    }
    if (method === 'POST') {
      const dto = parse(CreateProviderSchema, body)
      return transact(
        (s) => createProvider(s, dto),
        !!dto.apiKeys?.length || dto.providerSettings?.extraHeaders !== undefined
      )
    }
    throw new Error('不支持的供应商操作')
  }
  if (!path) {
    if (id === 'order:batch' && method === 'PATCH')
      return transact((s) => reorder(s, parse(OrderBatchRequestSchema, body).moves))
    if (method === 'GET') return getProvider(id)
    if (method === 'PATCH') {
      const patch = parse(UpdateProviderSchema, body)
      return transact((s) => updateProvider(s, id, patch), patch.providerSettings?.extraHeaders !== undefined)
    }
    if (method === 'DELETE') return transact((s) => removeProvider(s, id))
  }
  if (path === 'order' && method === 'PATCH')
    return transact((s) => reorder(s, [{ id, anchor: parse(OrderRequestSchema, body) }]))
  const key = path?.match(/^api-keys(?:\/([^/]+))?$/)
  if (key) return apiKeys(request, id, key[1])
  if (path === 'models:reconcile' && method === 'POST') {
    const { toAdd, toRemove } = parse(ReconcileProviderModelsSchema, body)
    if (
      toAdd.some((dto) => dto.providerId !== id) ||
      toRemove.some((uid) => parseUniqueModelId(uid).providerId !== id)
    ) {
      throw new Error('模型所属供应商不一致')
    }
    return transact((s) => {
      provider(s, id)
      if (toRemove.length) {
        const requested = new Set(toRemove)
        const defaults = new Set([
          getPreference('feature.quick_assistant.model_id'),
          getPreference('feature.translate.model_id')
        ])
        const removable = configs(s, id)
          .filter((row) => row.id !== s.settings.defaultModel && requested.has(toModelId(row)))
          .map((row) => model(s, row))
          .filter((item) => item.presetModelId && !defaults.has(item.id))
          .map((item) => item.id)
        removeModels(s, removable)
      }
      for (const item of toAdd) createModel(s, item)
      return configs(s, id).map((m) => model(s, m))
    })
  }
  if (method === 'GET') {
    const p = await getProvider(id)
    const preset = p.presetProviderId ?? p.id
    if (path === 'auth-config') return { type: 'api-key', required: !p.authOptional }
    if (path === 'preset') {
      const { fields } = parse(ProviderPresetQuerySchema, params)
      return {
        ...(fields.includes('endpointConfigs') ? { endpointConfigs: catalogEndpoints(preset) } : {}),
        ...(fields.includes('models')
          ? {
              models: registry
                .getOverridesForProvider(preset)
                .filter((m) => !m.disabled)
                .map((m) => projectModel(p, m.apiModelId ?? m.modelId))
            }
          : {})
      }
    }
    if (path === 'models:resolve') {
      const { ids } = parse(ResolveProviderModelsQuerySchema, params)
      return (Array.isArray(ids) ? ids : [ids]).map((raw) => projectModel(p, raw))
    }
    const route = path?.match(/^models\/(.+)\/routes$/)
    if (route && id === 'openrouter')
      return (await import('../model')).getOpenRouterRoutes(route[1], request.readDeadline)
    const image = path?.match(/^models\/(.+)\/image-generation-support$/)
    if (image) return registry.findModel(image[1])?.imageGeneration ?? null
  }
  throw new Error('不支持的供应商操作')
}

export function install(bridge: Bridge) {
  initialize(bridge)
  bridge.expose('rsProviderCredentials', credentials)
  bridge.data(/^\/models(?:\/(.+))?$/, (request, [, item]) => models(request, item && decodeURIComponent(item)))
  bridge.data(/^\/providers(?:\/([^/]+)(?:\/(.+))?)?$/, (request, [, id, path]) =>
    providers(request, id && decodeURIComponent(id), path && decodeURIComponent(path))
  )
}
