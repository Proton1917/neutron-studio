import { invoke } from '@tauri-apps/api/core'

import type { WebSearchCapability, WebSearchProviderId } from '@shared/data/preference/preferenceTypes'
import { WEB_SEARCH_PROVIDER_PRESET_MAP } from '@shared/data/presets/webSearchProviders'

import type { Bridge } from '../contract'
import { getPreference } from '../preferences'
import { read, write } from '../records'

type Feature = Exclude<WebSearchCapability, 'searchImages'>
interface Service {
  id: WebSearchProviderId
  host: string
}
interface Grant extends Service {
  token: string
  fallback?: Service
}
type Grants = Partial<Record<Feature, Grant>>

function service(feature: Feature, id: WebSearchProviderId): Service {
  const preset = WEB_SEARCH_PROVIDER_PRESET_MAP[id]?.capabilities.find((entry) => entry.feature === feature)
  if (!preset) throw new Error('此服务不支持所选网络工具。')
  const custom = getPreference('chat.web_search.provider_overrides')[id]?.capabilities?.[feature]
  const host = (custom?.apiHost ?? preset.apiHost ?? '').trim()
  return { id, host }
}

function selected(feature: Feature) {
  const id = getPreference(
    feature === 'searchKeywords'
      ? 'chat.web_search.default_search_keywords_provider'
      : 'chat.web_search.default_fetch_urls_provider'
  )
  return service(feature, id)
}

function backup(feature: Feature, id: WebSearchProviderId) {
  return service(feature, feature === 'searchKeywords' ? 'exa-mcp' : id === 'fetch' ? 'jina' : 'fetch')
}

function matches(a: Service, b: Service) {
  return a.id === b.id && a.host === b.host
}

async function grants() {
  const stored = (await read<Grants>('web', 'routes')) ?? {}
  for (const feature of ['searchKeywords', 'fetchUrls'] as const) {
    const grant = stored[feature]
    if (
      grant &&
      (!matches(grant, selected(feature)) || (grant.fallback && !matches(grant.fallback, backup(feature, grant.id))))
    ) {
      delete stored[feature]
    }
  }
  return stored
}

async function allow(feature: Feature, visible: Service, enabled: boolean, fallback: boolean) {
  const current = await grants()
  if (enabled) {
    const target = selected(feature)
    if (!target.host && target.id !== 'fetch' && target.id !== 'duckduckgo')
      throw new Error('请先填写网络搜索服务地址。')
    if (!matches(target, visible)) throw new Error('所选服务已变更，请重新确认。')
    current[feature] = {
      ...target,
      token: crypto.randomUUID(),
      ...(fallback && { fallback: backup(feature, target.id) })
    }
  } else delete current[feature]
  await write('web', 'routes', current)
  return current
}

export async function clientRoutes() {
  const { searchKeywords, fetchUrls } = await grants()
  return { search: searchKeywords?.token, fetch: fetchUrls?.token }
}

export function install(bridge: Bridge) {
  bridge.expose('rsWeb', { grants, allow })
  bridge.rpc('web_search.search_keywords', async ({ providerId, keywords }) => {
    const route = providerId ? service('searchKeywords', providerId) : selected('searchKeywords')
    await invoke('web_lookup', { route, operation: 'web_search', inputs: keywords })
  })
  bridge.rpc('web_search.fetch_urls', async ({ providerId, urls }) => {
    const route = providerId ? service('fetchUrls', providerId) : selected('fetchUrls')
    await invoke('web_lookup', { route, operation: 'web_fetch', inputs: urls })
  })
}
