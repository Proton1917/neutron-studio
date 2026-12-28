// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest'

import { DEFAULT_ASSISTANT_SETTINGS } from '@shared/data/types/assistant'
import { McpServerSchema, type McpServer } from '@shared/data/types/mcpServer'

import type { Message } from '../../src/types'
import { copyForIpc } from '../preferences/cache'
import { createBridge } from '../runtime'
import { type ToolSegment, approvalId, emitToolProgress, getToolInfo, toolOutput } from './approval'
import { installCalls, toolResult } from './calls'
import { Catalog } from './catalog'

const fixture = vi.hoisted(() => ({
  records: {} as Record<string, unknown>,
  library: {} as Record<string, unknown>,
  servers: [] as unknown[],
  launches: 0,
  listener: undefined as undefined | ((event: { payload: unknown }) => void),
  unsubscribed: [] as string[],
  disconnected: [] as string[],
  purpose: '计算两个整数的最大公约数。',
  decisions: [] as unknown[],
  stopped: [] as string[],
  pending: null as ToolSegment | null
}))

vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, fn: typeof fixture.listener) => {
    if (name === 'mcp-runtime') fixture.listener = fn
    return () => {}
  }
}))

vi.mock('@tauri-apps/api/core', () => ({
  async invoke(cmd: string, input: any) {
    switch (cmd) {
      case 'mcp_protocol_drain':
      case 'external_tools':
        return []
      case 'mcp_disconnect':
        fixture.disconnected.push(input.serverId)
        return
      case 'mcp_unobserve':
        fixture.unsubscribed.push(input.id)
        return
      case 'mcp_stop':
        return
      case 'mcp_observe':
        return true
      case 'read_records':
        return copyForIpc(fixture.records)
      case 'patch_records':
        Object.assign(fixture.records, copyForIpc(input.updates))
        for (const id of input.deletions) delete fixture.records[id]
        return
      case 'library_index':
        return {
          assistants: ['active', 'trash', 'other'].map((id) => ({ id, name: id, prompt: '', createdAt: 1 })),
          topics: [],
          records: copyForIpc(fixture.library)
        }
      case 'library_change':
        Object.assign(fixture.library, copyForIpc(input.change.patch.updates))
        return
      case 'mcp_servers':
        if (!Array.isArray(fixture.servers)) throw new Error('MCP 设置文件格式错误，原文件已保留。')
        return copyForIpc(fixture.servers)
      case 'mcp_save':
        fixture.servers = copyForIpc(input.list)
        return
      case 'mcp_discover':
        fixture.launches++
        return {
          id: crypto.randomUUID(),
          config: copyForIpc(input.config),
          enabled: true,
          version: '1.0.0',
          resources: [{ uri: 'math://stats', name: '运算次数', mimeType: 'application/json' }],
          tools: [
            {
              name: 'gcd',
              alias: 'mcp_math_' + fixture.launches,
              enabled: true,
              parameters: { type: 'object' },
              description: fixture.purpose,
              policy: { annotations: null, visibility: null }
            }
          ]
        }
      case 'mcp_prompt':
        return [{ name: '整数', uriTemplate: 'math://number/{n}' }]
      case 'mcp_read':
        return { text: input.uri, totalChars: input.uri.length, mimeType: 'text/plain', isBinary: false }
      case 'mcp_tool_result':
        return input.topicId === 'topic' && input.messageId === 'answer' && input.callId === fixture.pending?.call.id
          ? fixture.pending
          : null
      case 'approve':
        fixture.decisions.push(input)
        return
      case 'stop':
        fixture.stopped.push(input.messageId)
        return
      default:
        throw new Error(cmd)
    }
  }
}))

beforeEach(() => {
  Object.assign(fixture, {
    records: {},
    library: {},
    servers: [],
    launches: 0,
    unsubscribed: [],
    disconnected: [],
    listener: undefined,
    purpose: '计算两个整数的最大公约数。',
    decisions: [],
    stopped: [],
    pending: null
  })
})

async function open() {
  const runtime = createBridge()
  const cache = new Map<string, unknown>()
  const catalog = new Catalog(runtime.bridge, (key, value) => cache.set(key, value))
  await catalog.load()
  const data = async (method: 'POST' | 'PATCH', body: unknown, id?: string, alias?: string) =>
    (await catalog.data(
      { id: 'request', path: '/mcp-servers', method, body, headers: alias ? { 'If-Match': alias } : undefined },
      id
    )) as McpServer
  return { catalog, data, cache }
}

it('creates a passive server, discovers on activation and persists scoped permissions across refresh and reopen', async () => {
  const { catalog, data, cache } = await open()
  const row = McpServerSchema.parse(
    await data('POST', {
      name: '数学工具',
      type: 'stdio',
      command: '/usr/bin/python3',
      args: ['-B', 'math.py'],
      isActive: false,
      installSource: 'manual'
    })
  )
  expect(await catalog.version(row.id, false)).toBeNull()
  expect(fixture.launches).toBe(0)
  await data('PATCH', { isActive: true }, row.id)
  await Promise.all([catalog.refresh(row.id), catalog.refresh(row.id)])
  expect(fixture.launches).toBe(1)
  expect(await catalog.version(row.id, false)).toBe('1.0.0')
  expect(cache.get('mcp.tools.' + row.id)).toMatchObject([{ name: 'gcd', id: 'mcp_math_1', serverId: row.id }])
  expect(getToolInfo('mcp_math_1')).toMatchObject({ serverName: '数学工具', name: 'gcd' })
  expect(catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [] })).toEqual([])
  expect(catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [row.id] })).toEqual(['mcp_math_1'])
  await data('PATCH', { disabledTools: ['gcd'] }, row.id)
  expect(catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [row.id] })).toEqual([])
  await data('PATCH', { name: '算术', timeout: 3 }, row.id)
  await catalog.refresh(row.id)
  const reopened = await open()
  expect(reopened.catalog.get(row.id).row).toMatchObject({ name: '算术', timeout: 3, disabledTools: ['gcd'] })
  expect(reopened.catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [row.id] })).toEqual([])
  await reopened.data('PATCH', { disabledTools: [] }, row.id)
  expect(reopened.catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [row.id] })).toEqual([
    'mcp_math_1'
  ])
  await reopened.data('PATCH', { disabledTools: ['gcd'] }, row.id)
  await reopened.data('PATCH', { command: 'another' }, row.id)
  expect(reopened.catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [row.id] })).toEqual([])
  expect(getToolInfo('mcp_math_1')).toBeUndefined()
  const edited = await open()
  await edited.catalog.refresh(row.id)
  expect(edited.catalog.get(row.id).row.disabledTools).toEqual(['gcd'])
  expect(getToolInfo('mcp_math_1')).toBeUndefined()
  await edited.catalog.remove(row.id)
  expect(fixture.servers).toEqual([])
  expect(fixture.records).toEqual({})
})

it('requires explicit consent for a known alias and expires it when the tool or its origin changes', async () => {
  const { catalog, data } = await open()
  const { id } = await data('POST', {
    name: '数学',
    type: 'stdio',
    command: '/usr/bin/python3',
    args: ['-B', 'math_service.py'],
    disabledAutoApproveTools: [],
    isActive: true
  })
  await catalog.refresh(id)
  const original = catalog.get(id).tools[0].alias
  expect(catalog.selected({ settings: { ...DEFAULT_ASSISTANT_SETTINGS, mcpMode: 'auto' }, mcpServerIds: [] })).toEqual([
    original
  ])
  expect(catalog.get(id).row.disabledAutoApproveTools).toEqual(['gcd'])
  const grant = { disabledAutoApproveTools: [] }
  await expect(data('PATCH', grant, id)).rejects.toThrow()
  await expect(data('PATCH', grant, id, original + 'x')).rejects.toThrow()
  await data('PATCH', grant, id, original)
  await data('PATCH', { name: '算术' }, id)
  await catalog.refresh(id)
  const reopened = await open()
  expect(reopened.catalog.get(id).row.disabledAutoApproveTools).toEqual([])
  expect(getToolInfo(original)?.serverName).toBe('算术')
  fixture.purpose = '计算两个整数的公约数。'
  await reopened.catalog.refresh(id)
  expect(reopened.catalog.get(id).row.disabledAutoApproveTools).toEqual(['gcd'])
  expect(getToolInfo(original)).toBeUndefined()
  await expect(reopened.data('PATCH', grant, id, original)).rejects.toThrow()
  for (const update of [
    { args: ['-B', 'math_service.py', '--help'] },
    { command: 'python3' },
    { type: 'streamableHttp', baseUrl: 'http://127.0.0.1:12345/mcp' },
    { baseUrl: 'http://127.0.0.1:12345/other' }
  ]) {
    const before = reopened.catalog.get(id).tools[0].alias
    await reopened.data('PATCH', grant, id, before)
    await reopened.data('PATCH', update, id)
    expect(reopened.catalog.get(id).tools).toHaveLength(0)
    await reopened.catalog.refresh(id)
    expect(reopened.catalog.get(id).row.disabledAutoApproveTools).toEqual(['gcd'])
    expect(getToolInfo(before)).toBeUndefined()
  }
})

it('requires new approval after disabling a tool or server, even if the caller resubmits old settings', async () => {
  const { catalog, data } = await open()
  const { id } = await data('POST', {
    name: '数学',
    type: 'stdio',
    command: '/usr/bin/python3',
    args: ['-B', 'math_service.py'],
    isActive: true
  })
  await catalog.refresh(id)
  const alias = catalog.get(id).tools[0].alias
  for (const action of [{ disabledTools: ['gcd'] }, { isActive: false }]) {
    await data('PATCH', { disabledAutoApproveTools: [] }, id, alias)
    await data('PATCH', action, id)
    await data('PATCH', { isActive: true, disabledTools: [], disabledAutoApproveTools: [] }, id)
    expect(catalog.get(id).row.disabledAutoApproveTools).toEqual(['gcd'])
  }
})

it('serves the original renderer DataApi and MCP RPC envelopes without opening a passive server', async () => {
  const { install } = await import('./index')
  const { bridge, start } = createBridge()
  install(bridge)
  await start()
  expect(await window.api.ipcApi.request('mcp.protocol_install.list_pending')).toEqual({ ok: true, data: [] })
  expect(fixture.servers).toEqual([])
  expect(fixture.launches).toBe(0)
  const path = '/mcp-servers'
  const response = await window.api.dataApi.request({
    id: 'new',
    path,
    method: 'POST',
    body: {
      name: '数学工具',
      command: '/usr/bin/python3',
      args: ['-B', 'math.py'],
      type: 'stdio',
      isActive: false
    }
  })
  const serverId = McpServerSchema.parse(response.data).id
  expect(
    (await window.api.dataApi.request({ id: 'read', path, method: 'GET', params: { isActive: true } })).data
  ).toEqual({ page: 1, items: [], total: 0 })
  expect(fixture.launches).toBe(0)
  await window.api.dataApi.request({
    id: 'toggle',
    path: path + '/' + serverId,
    method: 'PATCH',
    body: { isActive: true }
  })
  expect(await window.api.ipcApi.request('mcp.server.refresh_tools', { serverId })).toMatchObject({ ok: true })
  expect(await window.api.ipcApi.request('mcp.server.list_resources', { serverId })).toMatchObject({
    ok: true,
    data: [{ uri: 'math://stats', mimeType: 'application/json', serverId, serverName: '数学工具' }]
  })
  const { renderHook, waitFor } = await import('@testing-library/react')
  const { default: useSWR } = await import('swr')
  const deletedAt = '2026-12-26T10:00:00.000Z'
  fixture.library = {
    'assistant:active': { mcpServerIds: [serverId, 'second'], settings: { temperature: 0.25 } },
    'assistant:trash': { mcpServerIds: [serverId], deletedAt },
    'assistant:other': { mcpServerIds: ['second'] }
  }
  const changes = vi.fn()
  window.api.dataApi.onDataChanged(changes)
  const row = { id: 'active', modelName: '本地', mcpServerIds: [serverId, 'second'] }
  const edit = () =>
    renderHook(() => ({
      detail: useSWR(['/assistants/active'], () => row, { revalidateIfStale: false }).data,
      list: useSWR(['/assistants', { limit: 500 }], () => ({ items: [row], total: 1 }), { revalidateIfStale: false })
        .data
    }))
  const before = edit()
  await waitFor(() => expect(before.result.current).toEqual({ detail: row, list: { items: [row], total: 1 } }))
  before.unmount()
  expect(await window.api.ipcApi.request('mcp.server.remove', { serverId })).toMatchObject({ ok: true })
  expect(fixture.servers).toHaveLength(0)
  expect(fixture.library).toMatchObject({
    'assistant:active': { mcpServerIds: ['second'], settings: { temperature: 0.25 } },
    'assistant:trash': { mcpServerIds: [], deletedAt }
  })
  expect(fixture.library['assistant:other']).toEqual({ mcpServerIds: ['second'] })
  expect(changes).toHaveBeenCalledWith(
    expect.arrayContaining([{ endpoint: '/assistants/:id', entityIds: ['active', 'trash'] }])
  )
  const reopened = edit()
  const unlinked = { ...row, mcpServerIds: ['second'] }
  expect(reopened.result.current).toMatchObject({ detail: unlinked, list: { items: [unlinked], total: 1 } })
  reopened.unmount()
})

it('shows current server availability when returning from settings with the list unmounted', async () => {
  const { act, renderHook, waitFor } = await import('@testing-library/react')
  const { default: useSWR } = await import('swr')
  const { catalog, data } = await open()
  const path = '/mcp-servers'
  const { id } = await data('POST', { name: '数学工具', type: 'stdio', command: '/usr/bin/python3', isActive: false })
  const read = () => catalog.data({ id: 'list', path, method: 'GET' }) as { items: McpServer[] }
  const show = () => renderHook(() => useSWR([path], read, { revalidateIfStale: false }))
  const initial = show()
  await waitFor(() => expect(initial.result.current.data?.items[0]?.isActive).toBe(false))
  initial.unmount()
  // First access must finish without an animation frame, even after the settings list unmounted.
  const detail = renderHook(() => {
    const { data, isLoading } = useSWR([path, { id }], read)
    return { data, isLoading }
  })
  await act(async () => {})
  expect(detail.result.current.isLoading).toBe(false)
  expect(detail.result.current.data?.items[0]?.id).toBe(id)
  await act(async () => {
    await data('PATCH', { isActive: true }, id)
    await catalog.refresh(id)
  })
  detail.unmount()
  const assistant = show()
  expect(assistant.result.current.data?.items[0]).toMatchObject({
    id,
    isActive: true,
    disabledAutoApproveTools: ['gcd']
  })
  assistant.unmount()
  await data('PATCH', { isActive: false }, id)
  const disabled = show()
  expect(disabled.result.current.data?.items[0]).toMatchObject({ id, isActive: false })
  disabled.unmount()
})

it('discovers the tools of a manually created active server before its first assistant request', async () => {
  const { catalog, data } = await open()
  const { id } = await data('POST', {
    name: '数学工具',
    type: 'stdio',
    command: '/usr/bin/python3',
    args: ['-B', 'math_service.py'],
    isActive: true,
    installSource: 'manual'
  })
  expect(catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [id] })).toEqual(['mcp_math_1'])
  expect(catalog.get(id).row.disabledAutoApproveTools).toEqual(['gcd'])
})

it('keeps a damaged configuration out of unrelated chats and refuses to overwrite it', async () => {
  Object.assign(fixture, { servers: 'bad config' })
  const { catalog, data } = await open()
  expect(catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [] })).toEqual([])
  await expect(data('POST', { name: '数学工具', type: 'stdio', command: 'python3' })).rejects.toThrow('文件格式错误')
  expect(fixture.servers).toBe('bad config')
})

it('only previews discovered resources and URIs expanded from the selected server templates', async () => {
  const { catalog, data } = await open()
  const row = await data('POST', {
    name: '数学工具',
    type: 'streamableHttp',
    baseUrl: 'http://127.0.0.1:1',
    isActive: true
  })
  await catalog.refresh(row.id)
  expect(await catalog.preview(row.id, 'math://stats', 64)).toMatchObject({ text: 'math://stats' })
  await expect(catalog.preview(row.id, 'math://number/12', 64)).rejects.toThrow()
  await catalog.query(row.id, { kind: 'templates' })
  expect(await catalog.preview(row.id, 'math://number/12', 64)).toMatchObject({ text: 'math://number/12' })
  await expect(catalog.preview(row.id, 'other://number/12', 64)).rejects.toThrow()
  await data('PATCH', { isActive: false }, row.id)
  await expect(catalog.preview(row.id, 'math://stats', 64)).rejects.toThrow('停用')
})

it('installs the original Python preset without spawning a program and never grants automatic approval', async () => {
  const { catalog, data } = await open()
  const row = McpServerSchema.parse(await data('POST', { name: '@neutron/python', activate: true }, 'install-preset'))
  expect(row.disabledAutoApproveTools).toEqual(['python_execute'])
  expect(catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [row.id] })).toEqual(['python_execute'])
  await expect(data('PATCH', { disabledAutoApproveTools: [] }, row.id)).rejects.toThrow('逐次批准')
  await data('PATCH', { disabledTools: ['python_execute'] }, row.id)
  const reopened = await open()
  expect(reopened.catalog.selected({ settings: DEFAULT_ASSISTANT_SETTINGS, mcpServerIds: [row.id] })).toEqual([])
  expect(fixture.launches).toBe(0)
  expect(fixture.servers).toEqual([])
})

const part: ToolSegment = {
  kind: 'tool',
  status: 'pending',
  call: { id: 'call:1/算术', name: 'mcp_math_gcd', arguments: { a: 108, b: 72 } },
  approved: null,
  result: null,
  image: null,
  progress: null
}

it('denies stale, cross-topic, mismatched and revoked approvals before dispatch but permits explicit refusal', async () => {
  const { bridge } = createBridge()
  let enabled = false
  installCalls(
    bridge,
    () => [],
    async () => enabled
  )
  fixture.pending = part
  const request = {
    topicId: 'topic',
    anchorId: 'answer',
    approvalId: approvalId('answer', part.call.id),
    approved: true
  }
  const submit = (overrides: Partial<typeof request> & { reason?: string }) =>
    window.api.ipcApi.request('ai.tool.respond_approval', { ...request, ...overrides })
  await submit({ anchorId: 'other' })
  await submit({ topicId: 'other' })
  await submit({ approvalId: approvalId('answer', 'stale') })
  expect(await submit({})).toMatchObject({
    ok: false,
    error: { code: 'mcp.approval_revoked', message: expect.stringContaining('请拒绝本次调用') }
  })
  expect(fixture.decisions).toEqual([])
  await submit({ approved: false, reason: '本轮不运行' })
  expect(fixture.decisions).toMatchObject([
    { messageId: 'answer', callId: part.call.id, allow: false, reason: '本轮不运行' }
  ])
  enabled = true
  await submit({})
  fixture.pending = { ...part, status: 'success', approved: true, result: '36' }
  await submit({})
  expect(fixture.decisions).toHaveLength(2)
  expect(fixture.decisions[1]).toMatchObject({ messageId: 'answer', callId: part.call.id, allow: true })
})

it('reports real fractions and stops only the unique running call in the requested topic', async () => {
  const { bridge } = createBridge()
  const updates: unknown[] = []
  const active = [
    { id: 'first', topicId: 'topic', segments: [{ ...part, status: 'running', progress: '1/2 求公约数' }] }
  ] as Message[]
  installCalls(
    bridge,
    () => active,
    async () => false
  )
  window.api.ipcApi.on('mcp.tool.call_progress', (payload) => updates.push(payload))
  emitToolProgress(bridge, active[0])
  expect(updates).toEqual([{ callId: part.call.id, progress: 0.5 }])
  const abort = (scope: string) => window.api.ipcApi.request('mcp.tool.abort_call', { callId: part.call.id, scope })
  await abort('other')
  await abort('topic')
  active.push({ ...active[0], id: 'second' })
  await abort('topic')
  expect(fixture.stopped).toEqual(['first'])
})

it('preserves UTF-8 across deferred result ranges without leaking another call or returning a huge preview', () => {
  const ref = { topicId: 'topic', messageId: 'answer', toolCallId: part.call.id }
  const result = { ...part, status: 'success' as const, result: '数🧮'.repeat(50000) }
  expect(toolResult(part, { ...ref, purpose: 'full' })).toEqual({ status: 'pending' })
  expect(toolResult(result, { ...ref, purpose: 'full', toolCallId: 'other' })).toEqual({ status: 'unavailable' })
  const preview = toolResult(result, { ...ref, purpose: 'preview' })
  expect(preview).toMatchObject({ truncated: true })
  expect(new TextEncoder().encode(JSON.stringify(preview)).length).toBeLessThan(32768)
  let cursor = 0
  let text = ''
  for (;;) {
    const response = toolResult(result, { ...ref, purpose: 'text-range', cursor })
    if (response.status !== 'ready' || response.purpose !== 'text-range') throw new Error('missing tool output')
    text += response.text
    if (!response.nextCursor) break
    cursor = response.nextCursor
  }
  expect(JSON.parse(text)).toEqual(toolOutput(result))
})

it('keeps MCP values out of the renderer catalog and invalidates discovery when credentials change', async () => {
  const { catalog, data } = await open()
  const server = await data('POST', {
    name: 'remote',
    type: 'streamableHttp',
    baseUrl: 'https://example.invalid',
    headers: { Authorization: 'Bearer public-example' },
    isActive: false
  })
  expect(server.headers?.Authorization).toBe('••••••••')
  await data('PATCH', { isActive: true }, server.id)
  await catalog.refresh(server.id)
  const first = catalog.get(server.id).tools[0]
  expect(first.enabled).toBe(true)
  await data('PATCH', { timeout: 5 }, server.id)
  expect(catalog.get(server.id).tools[0].alias).toBe(first.alias)
  expect(JSON.stringify([fixture.records, fixture.servers])).not.toContain('public-example')
  const reopened = await open()
  await expect(reopened.data('PATCH', { baseUrl: 'https://another.invalid' }, server.id)).rejects.toThrow('连接已变化')
  await reopened.data('PATCH', { headers: { Authorization: 'Bearer second' } }, server.id)
  expect(reopened.catalog.get(server.id).tools).toEqual([])
  const local = await data('POST', {
    name: 'local',
    type: 'stdio',
    command: 'python3',
    env: { EXAMPLE: 'private-value' }
  })
  expect(local.env?.EXAMPLE).toBe('••••••••')
  await expect(data('PATCH', { args: ['changed'] }, local.id)).rejects.toThrow('连接已变化')
  expect(JSON.stringify([fixture.records, fixture.servers])).not.toContain('private-value')
})

it('keeps only active server sessions warm and cancels one resource observer without closing a peer', async () => {
  const { data } = await open()
  const { id } = await data('POST', {
    name: 'math',
    type: 'stdio',
    command: 'uvx',
    args: ['math'],
    registryUrl: 'https://example.invalid/simple',
    longRunning: true,
    isActive: true
  })
  await data('POST', { name: 'inactive', type: 'stdio', command: 'python3', isActive: false })
  const { bridge } = createBridge()
  document.documentElement.dataset.rsWindow = 'quick'
  try {
    await new Catalog(bridge, () => {}).load(true)
    expect(fixture.launches).toBe(0)
  } finally {
    delete document.documentElement.dataset.rsWindow
  }
  const catalog = new Catalog(bridge, () => {})
  await catalog.load(true)
  await vi.waitFor(async () => expect(await catalog.version(id, false)).toBe('1.0.0'))
  expect(fixture.launches).toBe(1)
  expect(catalog.get(id).row).toMatchObject({ registryUrl: 'https://example.invalid/simple', longRunning: true })
  const events: unknown[] = []
  window.api.ipcApi.on('mcp.resource.changed', (payload) => events.push(payload))
  const uri = 'math://stats'
  const a = crypto.randomUUID(),
    b = crypto.randomUUID()
  await catalog.observeResource(id, uri, a)
  await catalog.observeResource(id, uri, b)
  await catalog.cancel(a)
  fixture.listener!({ payload: { serverId: id, change: { kind: 'updated', uri } } })
  expect(events).toMatchObject([
    { requestId: a, state: 'reconnecting' },
    { requestId: a, state: 'subscribed' },
    { requestId: b, state: 'reconnecting' },
    { requestId: b, state: 'subscribed' },
    { requestId: b, state: 'updated' }
  ])
  await catalog.stop(id)
  expect(fixture.unsubscribed).toEqual([a, b])
  expect(events.at(-1)).toMatchObject({ requestId: b, state: 'closed' })
  expect(fixture.disconnected).toContain(id)
  expect(await catalog.version(id, false)).toBeNull()
})

it('imports protocol endpoints disabled, rejects duplicate origins, and requires trust before activation', async () => {
  const { catalog, data } = await open()
  const remote = {
    name: 'remote',
    type: 'sse' as const,
    baseUrl: 'http://127.0.0.1:1/events',
    installSource: 'protocol' as const,
    isTrusted: false as const,
    isActive: false as const,
    installedAt: 1
  }
  await expect(catalog.importServers([remote, { ...remote, name: 'other' }])).rejects.toThrow('重复')
  expect(fixture.servers).toEqual([])
  const [row] = await catalog.importServers([remote])
  expect(row).toMatchObject(remote)
  await expect(data('PATCH', { isActive: true }, row.id)).rejects.toThrow('信任')
  expect(fixture.launches).toBe(0)
})
