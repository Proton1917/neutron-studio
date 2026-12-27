import { mutate } from 'swr'

import type { Assistant } from '@shared/data/types/assistant'

import type { Bridge } from '../contract'
import { changed } from '../library/relations'
import { assistantMeta, getAssistant, getTopic, iso, readCatalog, save, serialized } from '../library/state'
import { setSharedCache } from '../preferences'
import { activeMessages } from '../streams'
import { installCalls } from './calls'
import { Catalog } from './catalog'

export { approvalId, getToolInfo, parseApprovalId } from './approval'

let catalog: Catalog

async function removeServer(bridge: Bridge, serverId: string) {
  const { assistants } = await readCatalog()
  const affected = assistants.filter((a) => a.mcpServerIds.includes(serverId))
  await catalog.remove(serverId)
  if (!affected.length) return
  const updatedAt = iso()
  const unlink = (a: Assistant) =>
    a.mcpServerIds.includes(serverId)
      ? { ...a, mcpServerIds: a.mcpServerIds.filter((id) => id !== serverId), updatedAt }
      : a
  await save({ updates: Object.fromEntries(affected.map((a) => ['assistant:' + a.id, assistantMeta(unlink(a))])) })
  // An unmounted editor can otherwise reopen with the deleted ID and save it alongside the next binding.
  const paths = new Set(affected.map((a) => '/assistants/' + a.id))
  await Promise.all([
    mutate<Assistant>(
      (key) => Array.isArray(key) && paths.has(key[0]),
      (a) => a && unlink(a),
      false
    ),
    mutate<{ items: Assistant[] }>(
      (key) => Array.isArray(key) && key[0] === '/assistants',
      (page) => page && { ...page, items: page.items.map(unlink) },
      false
    )
  ])
  changed(
    bridge,
    [],
    affected.map((a) => a.id)
  )
}

export async function selectedTools(
  assistantId: string,
  current?: Awaited<ReturnType<typeof getAssistant>>
): Promise<string[]> {
  if (!assistantId) return []
  return catalog.selected(current ?? (await getAssistant(assistantId)))
}

export function install(bridge: Bridge) {
  catalog = new Catalog(bridge, setSharedCache)
  bridge.ready(() => catalog.load())
  bridge.data(/^\/mcp-servers(?:\/([^/]+))?$/, (request, match) => catalog.data(request, match[1]))

  installCalls(bridge, activeMessages, async (topicId, name) => {
    const { assistantId } = await getTopic(topicId)
    return !!assistantId && (await selectedTools(assistantId)).includes(name)
  })

  bridge.rpc('mcp.server.remove', ({ serverId }) => serialized(() => removeServer(bridge, serverId)))
  bridge.rpc('mcp.server.refresh_tools', ({ serverId }) => catalog.refresh(serverId))
  bridge.rpc('mcp.server.restart', async ({ serverId }) => {
    await catalog.stop(serverId)
    await catalog.refresh(serverId)
  })
  bridge.rpc('mcp.server.stop', ({ serverId }) => catalog.stop(serverId))
  bridge.rpc('mcp.server.get_version', ({ serverId, connect }) => catalog.version(serverId, connect))
  bridge.rpc('mcp.server.get_logs', ({ serverId }) => catalog.getLogs(serverId))
  bridge.rpc('mcp.server.get_instructions', ({ serverId }) => {
    const { server, row } = catalog.active(serverId)
    const text = server?.instructions
    if (!text) return undefined
    return { serverId, serverName: row.name, text: text.slice(0, 32768), truncated: text.length > 32768 }
  })
  bridge.rpc('mcp.server.list_resources', ({ serverId }) => {
    const { server, row } = catalog.active(serverId)
    return (
      server?.resources.map((r) => ({
        ...r,
        description: r.description ?? undefined,
        serverId,
        serverName: row.name
      })) ?? []
    )
  })
  bridge.rpc('mcp.server.read_resource_preview', ({ serverId, uri, maxChars, requestId }) =>
    catalog.preview(serverId, uri, maxChars, requestId)
  )
  bridge.rpc('mcp.catalog.observe', ({ serverId, requestId }) => catalog.observe(serverId, requestId))
  bridge.rpc('mcp.resource.observe', ({ serverId, uri, requestId }) => {
    catalog.active(serverId)
    bridge.emit('mcp.resource.changed', { serverId, uri, requestId, state: 'unsupported' })
  })
  bridge.rpc('mcp.request.cancel', ({ requestId }) => catalog.cancel(requestId))
  bridge.rpc('mcp.protocol_install.list_pending', () => [])
  bridge.rpc('mcp.server.list_prompts', ({ serverId }) => catalog.query(serverId, { kind: 'prompts' }))
  bridge.rpc('mcp.server.list_resource_templates', ({ serverId }) => catalog.query(serverId, { kind: 'templates' }))
  bridge.rpc('mcp.server.get_prompt', ({ serverId, name, args, requestId }) =>
    catalog.query(serverId, { kind: 'prompt', name, args }, requestId)
  )
  bridge.rpc('mcp.interaction.respond', () => false)
  for (const route of [
    'mcp.app.open',
    'mcp.app.close',
    'mcp.package.upload_dxt',
    'mcp.package.upload_mcpb',
    'mcp.server.cancel_authorization',
    'mcp.protocol_install.install',
    'mcp.protocol_install.cancel'
  ]) {
    bridge.rpc(route, () => {
      throw new Error('此版本暂不支持该 MCP 操作（' + route + '）。')
    })
  }
}
