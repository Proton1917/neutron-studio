import { invoke } from '@tauri-apps/api/core'

import type { RendererPersistCacheKey } from '@shared/data/cache/cacheSchemas'
import type { CacheEntry, CacheSyncMessage } from '@shared/data/cache/cacheTypes'

import type { Bridge } from '../contract'
import { isTemporary } from '../library/state'
import { list, patch } from '../records'

const shared = new Map<string, CacheEntry>()
const listeners = new Set<(message: CacheSyncMessage) => void>()
const selectedTopic = 'ui.chat.last_used_topic_id'
const storageKey = 'cs_cache_persist'
let channel: BroadcastChannel
let lastTopic: string | null = null

// The renderer already owns input history, searches and previews. Only mirror
// layout, assistant suggestions and navigation choices in the profile DB for nonpersistent webviews.
const layoutKeys = new Set<string>([
  'ui.sidebar.width',
  'ui.chat.sidebar.width',
  'ui.chat.artifact_pane.width',
  'ui.chat.resource_pane.width',
  'ui.chat.profile_pane.width',
  'ui.chat.profile_pane.starters',
  'ui.chat.profile_pane.hidden_starters',
  'ui.chat.narrow_width',
  'ui.chat.last_used_assistant_id',
  'ui.chat.right_pane_open_override',
  'ui.topic.expansion.assistant',
  'ui.topic.expansion.time',
  'ui.assistant.entity_rail.expansion',
  'ui.model_selector.presentation',
  'settings.provider.last_selected_provider_id',
  'settings.provider.filter_mode'
] satisfies RendererPersistCacheKey[])

export function copyForIpc<T>(value: T): T {
  if (!value || typeof value !== 'object') return value
  // oxlint-disable-next-line no-restricted-globals -- Electron isolates nested preference and cache values at the IPC boundary.
  return structuredClone(value)
}

function receive(message: CacheSyncMessage, notify: boolean) {
  const { type, key, value, expireAt } = message
  if (type === 'persist' && key === selectedTopic) lastTopic = value
  if (type === 'shared') {
    if (value === undefined) shared.delete(key)
    else shared.set(key, { value, expireAt })
  }
  if (notify) for (const listener of listeners) listener(copyForIpc(message))
}

export function setSharedCache(key: string, value: unknown, expireAt?: number) {
  const message: CacheSyncMessage = { type: 'shared', key, value, expireAt }
  receive(message, true)
  channel?.postMessage(message)
}

async function hydrate() {
  const [settings, { topicId }] = await Promise.all([
    list<unknown>('cache'),
    invoke<{ topicId: string | null }>('library_index', { selectionOnly: true })
  ])
  const stored = localStorage.getItem(storageKey)
  let renderer: Record<string, unknown> = {}
  if (stored) {
    try {
      const parsed = JSON.parse(stored)
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) renderer = parsed
    } catch {
      // Match CacheService's fallback to schema defaults for unreadable JSON.
    }
  }
  for (const [key, value] of Object.entries(settings)) {
    if (layoutKeys.has(key)) renderer[key] = value
  }
  lastTopic = topicId
  renderer[selectedTopic] = topicId
  localStorage.setItem(storageKey, JSON.stringify(renderer))
}

let pending: Record<string, unknown> = {}
let saving = false

// Coalesce pointer motion while SQLite is committing the previous width.
async function persist(key: string, value: unknown) {
  if (!layoutKeys.has(key) && key !== selectedTopic) return
  pending[key] = value
  if (saving) return
  saving = true
  while (Object.keys(pending).length) {
    const { [selectedTopic]: topicId, ...layout } = pending
    pending = {}
    try {
      if (Object.keys(layout).length) await patch('cache', layout)
      if (topicId) await invoke('select_topic', { topicId })
    } catch (error) {
      reportError(error)
    }
  }
  saving = false
}

export function installCache(bridge: Bridge) {
  channel = new BroadcastChannel('neutron-rs.cache')
  channel.onmessage = (event) => receive(event.data, true)
  const online = () => setSharedCache('network.online', navigator.onLine)
  window.addEventListener('online', online)
  window.addEventListener('offline', online)
  window.addEventListener(
    'pagehide',
    () => {
      window.removeEventListener('online', online)
      window.removeEventListener('offline', online)
      channel.close()
    },
    { once: true }
  )
  online()
  bridge.ready(hydrate)
  bridge.expose('cache', {
    broadcastSync(message: CacheSyncMessage) {
      const snapshot = copyForIpc(message)
      if (
        snapshot.type === 'persist' &&
        snapshot.key === selectedTopic &&
        snapshot.value &&
        isTemporary(snapshot.value)
      ) {
        receive({ ...snapshot, value: lastTopic }, true)
        return
      }
      receive(snapshot, false)
      if (snapshot.type === 'persist') void persist(snapshot.key, snapshot.value)
      channel.postMessage(snapshot)
    },
    onSync(callback: (message: CacheSyncMessage) => void) {
      const listener = (message: CacheSyncMessage) => callback(message)
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    async getAllShared() {
      const now = Date.now()
      for (const [key, entry] of shared) {
        if (entry.expireAt !== undefined && entry.expireAt <= now) shared.delete(key)
      }
      return copyForIpc(Object.fromEntries(shared))
    }
  })
}
