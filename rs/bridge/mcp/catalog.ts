import { UriTemplate } from '@modelcontextprotocol/client'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { isEqual } from 'es-toolkit/compat'
import { mutate } from 'swr'

import {
  CreateMcpServerSchema,
  InstallMcpServerPresetSchema,
  ListMcpServersQuerySchema,
  ReorderMcpServersSchema,
  UpdateMcpServerSchema,
  type CreateMcpServerDto
} from '@shared/data/api/schemas/mcpServers'
import type { DataRequest } from '@shared/data/api/types'
import type { Assistant } from '@shared/data/types/assistant'
import { ProtocolMcpServersInstallSchema, type ProtocolMcpServerInstall } from '@shared/data/types/mcpProtocolInstall'
import type { McpServer } from '@shared/data/types/mcpServer'
import type { McpServerLogEntry } from '@shared/types/mcp'
import { BuiltinMcpServerNames } from '@shared/utils/mcp'

import type { Bridge } from '../contract'
import { list, patch } from '../records'
import { resolveExecutable } from '../systemOptions'
import { replaceToolInfo, type ToolInfo } from './approval'

type Endpoint =
  | { type: 'stdio'; command: string; args: string[]; registryUrl?: string }
  | { type: 'http'; url: string }
  | { type: 'sse'; url: string }
type Config = {
  name: string
  endpoint: Endpoint
  timeoutSecs: number
  longRunning?: boolean
  fields?: { revision: string; names: string[] }
}
type Edit = { id: string; values: Record<string, string> }
const MASK = '••••••••'
type Tool = {
  name: string
  alias: string
  description: string
  parameters: object
  enabled: boolean
  autoApprove?: boolean
  policy?: object & { resourceUri?: string }
}
type Resource = { name: string; uri: string; description?: string | null; mimeType?: string }
type Server = {
  id: string
  config: Config
  enabled: boolean
  tools: Tool[]
  resources: Resource[]
  version?: string
  instructions?: string
}
type Metadata = Pick<
  McpServer,
  | 'description'
  | 'sortOrder'
  | 'tags'
  | 'provider'
  | 'providerUrl'
  | 'logoUrl'
  | 'installSource'
  | 'installedAt'
  | 'dxtPath'
  | 'dxtVersion'
  | 'isTrusted'
  | 'trustedAt'
  | 'createdAt'
  | 'updatedAt'
> & {
  python?: { enabled: boolean; toolEnabled: boolean }
  missingDisabled?: string[]
}
type Cache = (key: string, value: unknown) => void
type Entry = { row: McpServer; server?: Server; tools: Tool[] }
const PYTHON = BuiltinMcpServerNames.python
const SCOPE = 'mcp'
const python: Tool = {
  name: 'python_execute',
  alias: 'python_execute',
  enabled: true,
  description: '在本机 Pyodide 沙盒中运行 Python 代码，将执行结果返回给模型。',
  parameters: {
    type: 'object',
    required: ['code'],
    properties: {
      code: { type: 'string', minLength: 1, description: 'Python 代码' },
      context: { type: 'object', description: '脚本可用的变量' },
      timeout: {
        type: 'integer',
        minimum: 1000,
        maximum: 600000,
        default: 60000,
        description: '含排队和启动的总时限（毫秒）'
      }
    }
  }
}

function entry(id: string, metadata: Metadata, server?: Server): Entry {
  const { python: builtin, missingDisabled = [], ...fields } = metadata
  const endpoint = server?.config.endpoint
  const values = server?.config.fields && Object.fromEntries(server.config.fields.names.map((name) => [name, MASK]))
  const tools = server?.tools ?? [{ ...python, enabled: builtin!.toolEnabled }]
  const row: McpServer = {
    ...fields,
    id,
    name: server?.config.name ?? PYTHON,
    isActive: server?.enabled ?? builtin!.enabled,
    disabledTools: [
      ...tools.filter((t) => !t.enabled).map((t) => t.name),
      ...missingDisabled.filter((name) => !tools.some((t) => t.name === name))
    ],
    disabledAutoApproveTools: tools.filter((t) => !t.autoApprove).map((t) => t.name),
    ...(server && { timeout: server.config.timeoutSecs, longRunning: server.config.longRunning ?? false }),
    ...(endpoint?.type === 'http' || endpoint?.type === 'sse'
      ? {
          type: endpoint.type === 'sse' ? 'sse' : 'streamableHttp',
          baseUrl: endpoint.url,
          ...(values && { headers: values })
        }
      : endpoint
        ? { ...endpoint, ...(values && { env: values }) }
        : { type: 'inMemory' })
  }
  return { row, server, tools }
}

function metadata(row: McpServer, tools: Tool[] = []): Metadata {
  const {
    description,
    sortOrder,
    tags,
    provider,
    providerUrl,
    logoUrl,
    installSource,
    installedAt,
    dxtPath,
    dxtVersion,
    isTrusted,
    trustedAt,
    createdAt,
    updatedAt
  } = row
  // Preserve a revocation while a command edit leaves the new catalog undiscovered.
  const missingDisabled = row.disabledTools?.filter((name) => !tools.some((t) => t.name === name))
  return {
    description,
    sortOrder,
    tags,
    provider,
    providerUrl,
    logoUrl,
    installSource,
    installedAt,
    dxtPath,
    dxtVersion,
    isTrusted,
    trustedAt,
    createdAt,
    updatedAt,
    ...(missingDisabled?.length && { missingDisabled }),
    ...(row.type === 'inMemory' && {
      python: { enabled: row.isActive, toolEnabled: !row.disabledTools?.includes(python.name) }
    })
  }
}

function config(row: McpServer): Config {
  const name = row.name.trim()
  const longRunning = !!row.longRunning
  const timeoutSecs = row.timeout ?? 60
  if (!Number.isInteger(timeoutSecs) || timeoutSecs < 1 || timeoutSecs > 4294967295) {
    throw new Error('MCP 请求时限应为正整数秒。')
  }
  if (row.type === 'streamableHttp' || row.type === 'sse') {
    return {
      name,
      timeoutSecs,
      longRunning,
      endpoint: { type: row.type === 'sse' ? 'sse' : 'http', url: row.baseUrl?.trim() ?? '' }
    }
  }
  if (row.type && row.type !== 'stdio') throw new Error('请使用标准输入输出、SSE 或可流式传输的 HTTP 服务。')
  const registryUrl = row.registryUrl?.trim()
  return {
    name,
    timeoutSecs,
    longRunning,
    endpoint: {
      type: 'stdio',
      command: row.command?.trim() ?? '',
      args: row.args ?? [],
      ...(registryUrl && { registryUrl })
    }
  }
}

function permissions(tools: Tool[], row: McpServer, target?: string) {
  return tools.map((tool) => {
    const enabled = !row.disabledTools?.includes(tool.name)
    const approved = target === tool.alias ? !row.disabledAutoApproveTools?.includes(tool.name) : tool.autoApprove
    return { ...tool, enabled, autoApprove: enabled && row.isActive && approved === true }
  })
}

function sameEndpoint(a: Endpoint, b: Endpoint) {
  if (a.type !== 'stdio') return b.type === a.type && a.url === b.url
  return b.type === 'stdio' && a.command === b.command && a.registryUrl === b.registryUrl && isEqual(a.args, b.args)
}

type RuntimeEvent = {
  serverId: string
  change: { kind: 'tools' | 'prompts' | 'resources' | 'closed' } | { kind: 'updated'; uri: string }
}
type Observation = { serverId: string; uri: string }

export class Catalog {
  private entries: Entry[] = []
  private loadError?: Error
  private writes: Promise<void> = Promise.resolve()
  private readonly refreshes = new Map<string, { id: string; task: Promise<void> }>()
  private readonly previews = new Map<string, string>()
  private readonly templates = new Map<string, string[]>()
  private readonly observers = new Map<string, string>()
  private readonly subscriptions = new Map<string, Observation>()
  private readonly subscribing = new Set<string>()
  private readonly connected = new Set<string>()
  private readonly logs = new Map<string, McpServerLogEntry[]>()

  constructor(
    private bridge: Bridge,
    private cache: Cache
  ) {}

  async load(start = false) {
    // A damaged MCP profile must not prevent the renderer from opening unrelated conversations.
    try {
      await this.hydrate()
      if (start && document.documentElement.dataset.rsWindow !== 'quick') {
        const unlisten = await listen<RuntimeEvent>('mcp-runtime', ({ payload }) => this.onRuntimeEvent(payload), {
          target: 'main'
        })
        window.addEventListener(
          'pagehide',
          () => {
            unlisten()
            for (const requestId of this.subscriptions.keys()) void this.cancel(requestId)
          },
          { once: true }
        )
        void this.prewarm()
      }
    } catch (error) {
      this.loadError = new Error(String(error))
    }
  }

  private async prewarm() {
    const active = this.entries.filter(({ row, server }) => row.isActive && server)
    for (let i = 0; i < active.length; i += 3) {
      await Promise.allSettled(
        active.slice(i, i + 3).map(async (item) => {
          if (this.entries.includes(item)) await this.refresh(item.row.id)
        })
      )
    }
  }

  private onRuntimeEvent({ serverId, change }: RuntimeEvent) {
    if (!this.entries.some(({ row }) => row.id === serverId && row.isActive)) return
    switch (change.kind) {
      case 'tools':
      case 'resources':
        void this.refresh(serverId).catch(() => {})
        break
      case 'prompts':
        if ([...this.observers.values()].includes(serverId))
          this.bridge.emit('mcp.catalog.changed', { serverId, kind: 'prompts' })
        break
      case 'updated':
        for (const [requestId, entry] of this.subscriptions) {
          if (entry.serverId === serverId && entry.uri === change.uri)
            this.bridge.emit('mcp.resource.changed', { ...entry, requestId, state: 'updated' })
        }
        break
      case 'closed':
        this.status(serverId, 'error', 'MCP 服务已断开。')
        for (const [requestId, entry] of this.subscriptions) {
          if (entry.serverId === serverId) void this.subscribe(entry, requestId)
        }
    }
  }

  private async hydrate() {
    const [servers, records] = await Promise.all([invoke<Server[]>('mcp_servers'), list<Metadata>(SCOPE)])
    if (servers.some((s) => !s.id)) {
      for (const server of servers) server.id ||= crypto.randomUUID()
      await invoke('mcp_save', { list: servers })
    }
    this.entries = servers.map((s) => entry(s.id, records[s.id] ?? {}, s))
    for (const [id, meta] of Object.entries(records)) {
      if (meta.python) this.entries.push(entry(id, meta))
    }
    this.entries.sort((a, b) => (a.row.sortOrder ?? 0) - (b.row.sortOrder ?? 0))
    this.publish()
    for (const { row, server } of this.entries) {
      this.status(row.id, !row.isActive ? 'disabled' : server ? 'connecting' : 'connected')
    }
  }

  private publish() {
    const info: [string, ToolInfo][] = []
    for (const { row, tools } of this.entries) {
      const descriptors = tools.map((t) => {
        const item = { serverId: row.id, serverName: row.name, name: t.name, description: t.description }
        const resourceUri = t.policy?.resourceUri
        info.push([t.alias, { ...item, ...(resourceUri && { resourceUri, serverKey: row.id + ':' + t.alias }) }])
        // Publish permissions together with the tool identity to avoid mixing two catalog revisions.
        return {
          ...item,
          type: 'mcp',
          id: t.alias,
          inputSchema: t.parameters,
          _meta: {
            ...(resourceUri && { ui: { resourceUri } }),
            'neutron/enabled': t.enabled,
            'neutron/automatic': t.autoApprove === true,
            'neutron/canApprove':
              !!t.policy && !!t.description.trim() && 'type' in t.parameters && t.parameters.type === 'object'
          }
        }
      })
      this.cache('mcp.tools.' + row.id, row.isActive ? descriptors : [])
    }
    replaceToolInfo(info)
  }

  private status(serverId: string, state: 'disabled' | 'connecting' | 'connected' | 'error', lastError?: string) {
    if (state === 'connected') this.connected.add(serverId)
    else if (state !== 'connecting') this.connected.delete(serverId)
    this.cache('mcp.status.' + serverId, { state, lastCheckedAt: Date.now(), lastError })
  }

  private log(id: string, message: string, level: 'info' | 'error' = 'info') {
    const line = { timestamp: Date.now(), level, message }
    this.logs.set(id, [...this.getLogs(id).slice(-199), line])
    this.bridge.emit('mcp.server.log', { serverId: id, ...line })
  }

  getLogs(id: string) {
    return this.logs.get(id) ?? []
  }

  get(id: string): Entry {
    if (this.loadError) throw this.loadError
    const item = this.entries.find((s) => s.row.id === id)
    if (!item) throw new Error('未找到 MCP 服务器。')
    return item
  }

  active(id: string) {
    const item = this.get(id)
    if (!item.row.isActive) throw new Error('MCP 服务器已停用。')
    return item
  }

  selected(assistant: Pick<Assistant, 'settings' | 'mcpServerIds'>) {
    const mode = assistant.settings?.mcpMode ?? 'manual'
    if (mode === 'disabled' || (mode === 'manual' && !assistant.mcpServerIds.length)) return []
    if (this.loadError) throw this.loadError
    return this.entries
      .filter(({ row }) => row.isActive && (mode === 'auto' || assistant.mcpServerIds.includes(row.id)))
      .flatMap(({ tools }) => tools.filter((t) => t.enabled).map((t) => t.alias))
  }

  private serialize<T>(action: () => Promise<T>): Promise<T> {
    if (this.loadError) return Promise.reject(this.loadError)
    const task = this.writes.then(action)
    this.writes = task.then(
      () => {},
      () => {}
    )
    return task
  }

  private async commit(
    next: Entry[],
    updated: Entry[],
    deleted: string[] = [],
    native = true,
    grant?: string,
    edit?: Edit
  ) {
    if (native) {
      const warning = await invoke<string | null>('mcp_save', {
        list: next.flatMap((s) => (s.server ? [s.server] : [])),
        grant,
        ...(edit && { edit })
      })
      if (warning) {
        const { toast } = await import('@renderer/services/toast')
        toast.warning(warning)
      }
    }
    if (updated.length || deleted.length) {
      await patch(SCOPE, Object.fromEntries(updated.map(({ row, tools }) => [row.id, metadata(row, tools)])), deleted)
    }
    this.entries = next
    this.publish()
    // Update existing views only. Seeding an unseen key defers its first fetch to an animation frame.
    const items = next.map(({ row }) => row)
    const existing = (id?: string) => (key: unknown) =>
      Array.isArray(key) && key[0] === '/mcp-servers' && (id ? key[1]?.id === id : key.length === 1)
    await Promise.all([
      mutate(existing(), { items, total: items.length, page: 1 }, false),
      ...updated.map(({ row }) => mutate(existing(row.id), { items: [row], total: 1, page: 1 }, false)),
      ...deleted.map((id) => mutate(existing(id), { items: [], total: 0, page: 1 }, false))
    ])
    this.bridge.changed([{ endpoint: '/mcp-servers', kind: 'membership' }, { endpoint: '/mcp-servers/:id' }])
  }

  private async put(body: Partial<CreateMcpServerDto>, current?: Entry, builtin = false, expectedAlias?: string) {
    const now = new Date().toISOString()
    const row: McpServer = {
      id: crypto.randomUUID(),
      name: '',
      isActive: false,
      installSource: 'manual',
      sortOrder: this.entries.length,
      createdAt: now,
      ...current?.row,
      ...body,
      updatedAt: now
    }
    row.name = row.name.trim()
    if (!row.name || this.entries.some((s) => s.row.id !== row.id && s.row.name === row.name))
      throw new Error('服务名称为空或重复。')
    const remote = row.type === 'streamableHttp' || row.type === 'sse'
    const values = (remote ? row.headers : row.env) ?? {}
    const names = Object.keys(values).sort()
    if (
      (names.length && (row.type === 'inMemory' || !['manual', 'protocol'].includes(row.installSource ?? ''))) ||
      Object.keys((remote ? row.env : row.headers) ?? {}).length
    ) {
      throw new Error('请在 HTTP 服务中填写请求头，或在标准输入输出服务中填写环境变量。')
    }
    let edit: Edit | undefined
    let target: string | undefined
    if (expectedAlias && current && body.disabledTools && Object.keys(body).length === 1) {
      const tool = current.tools.find((t) => t.alias === expectedAlias)
      if (!tool || !current.row.isActive) throw new Error('工具已变更，请重新核对。')
      const disabled = new Set(current.row.disabledTools)
      if (body.disabledTools.includes(tool.name)) disabled.add(tool.name)
      else disabled.delete(tool.name)
      row.disabledTools = [...disabled]
    }
    if (current && body.disabledAutoApproveTools && Object.keys(body).length === 1) {
      if (!current.server) throw new Error('Python 需要逐次批准工具调用。')
      const tool = current.tools.find((t) => t.alias === expectedAlias)
      if (!current.row.isActive || !tool?.enabled || !tool.policy || !tool.description.trim()) {
        throw new Error('工具未启用、定义已变化或信息不完整，请重新核对。')
      }
      target = tool.alias
    }
    if (row.installSource === 'protocol' && !row.isTrusted && row.isActive) throw new Error('请先确认信任此服务器。')
    let server: Server | undefined
    const previous = current?.server
    if (builtin || current?.row.type === 'inMemory') {
      if (row.name !== PYTHON || row.type !== 'inMemory') throw new Error('不能更改内置 Python 服务的身份。')
    } else {
      if (row.name === PYTHON || row.installSource === 'builtin') throw new Error('请通过内置工具添加 Python。')
      const cfg = config(row)
      if (cfg.endpoint.type === 'stdio' && current?.row.command !== cfg.endpoint.command) {
        cfg.endpoint.command = (await resolveExecutable(cfg.endpoint.command)) ?? cfg.endpoint.command
      }
      const same = previous && sameEndpoint(cfg.endpoint, previous.config.endpoint)
      const saved = previous?.config.fields
      if (names.length) {
        if (names.some((name) => values[name] === MASK && (!same || !saved?.names.includes(name)))) {
          throw new Error('连接已变化，请清除或重新填写请求头或环境变量。')
        }
        if (saved && isEqual(names, saved.names) && names.every((name) => values[name] === MASK)) cfg.fields = saved
        else {
          cfg.fields = { revision: crypto.randomUUID(), names }
          edit = { id: row.id, values }
        }
      }
      const keep = previous && same && cfg.fields?.revision === saved?.revision
      server = {
        ...(keep ? previous : { tools: [], resources: [] }),
        id: row.id,
        config: cfg,
        enabled: row.isActive,
        tools: keep ? permissions(previous.tools, row, target) : []
      }
    }
    const item = entry(row.id, metadata(row), server)
    const next = current ? this.entries.map((s) => (s === current ? item : s)) : [...this.entries, item]
    await this.commit(next, [item], [], !!server, target, edit)
    if (
      !row.isActive ||
      (server &&
        previous &&
        (server.config.name !== previous.config.name ||
          server.config.timeoutSecs !== previous.config.timeoutSecs ||
          !!server.config.longRunning !== !!previous.config.longRunning ||
          server.config.fields?.revision !== previous.config.fields?.revision ||
          !sameEndpoint(server.config.endpoint, previous.config.endpoint)))
    ) {
      await this.stop(row.id)
    }
    if (!row.isActive) this.status(row.id, 'disabled')
    else if (!server) this.status(row.id, 'connected')
    else if (!current?.row.isActive || !server.version) this.status(row.id, 'connecting')
    return item.row
  }

  install(input: CreateMcpServerDto) {
    return this.serialize(() => this.put(CreateMcpServerSchema.parse({ ...input, isActive: false })))
  }

  importServers(input: ProtocolMcpServerInstall[]) {
    return this.serialize(async () => {
      const rows = ProtocolMcpServersInstallSchema.parse(input)
      const names = new Set(this.entries.map((s) => s.row.name))
      const endpoints = this.entries.flatMap((s) => (s.server ? [s.server.config.endpoint] : []))
      for (const row of rows) {
        const name = row.name.trim()
        const cfg = config({ ...row, name, id: '' })
        if (!name || names.has(name) || endpoints.some((ep) => sameEndpoint(ep, cfg.endpoint)))
          throw new Error('服务器名称或启动配置重复。')
        names.add(name)
        endpoints.push(cfg.endpoint)
      }
      const before = this.entries
      const added: McpServer[] = []
      try {
        for (const row of rows) added.push(await this.put(row))
        return added
      } catch (error) {
        await this.commit(
          before,
          [],
          added.map((row) => row.id)
        )
        throw error
      }
    })
  }

  data(req: DataRequest, id?: string) {
    if (this.loadError) throw this.loadError
    if (req.method === 'GET') {
      if (id) return this.get(id).row
      const q = ListMcpServersQuerySchema.parse(req.params ?? {})
      const items = this.entries
        .map((s) => s.row)
        .filter(
          (s) =>
            (!q.id || s.id === q.id) &&
            (q.isActive == null || s.isActive === q.isActive) &&
            (!q.type || s.type === q.type)
        )
      return { items, total: items.length, page: 1 }
    }
    if (!id && req.method === 'POST') {
      const dto = CreateMcpServerSchema.parse(req.body)
      return this.serialize(() => this.put(dto)).then(async (row) => {
        // The assistant's manual-add dialog enables the new server without opening settings.
        if (!row.isActive || dto.installSource !== 'manual') return row
        await this.refresh(row.id)
        return this.get(row.id).row
      })
    }
    return this.serialize(async () => {
      if (id === 'install-preset' && req.method === 'POST') {
        const { name, activate } = InstallMcpServerPresetSchema.parse(req.body)
        if (name !== PYTHON) throw new Error('当前版本支持内置 Python，其他服务可用标准输入输出或流式 HTTP 添加。')
        const installed = this.entries.find((s) => s.row.name === name && s.row.type === 'inMemory')
        return this.put(
          {
            name,
            type: 'inMemory',
            installSource: 'builtin',
            isTrusted: true,
            isActive: activate || !!installed?.row.isActive,
            description: python.description
          },
          installed,
          true
        )
      }
      if (req.method !== 'PATCH') throw new Error('不支持的 MCP 服务操作。')
      if (id) return this.put(UpdateMcpServerSchema.parse(req.body), this.get(id), false, req.headers?.['If-Match'])
      const { orderedIds } = ReorderMcpServersSchema.parse(req.body)
      if (orderedIds.length !== this.entries.length || new Set(orderedIds).size !== orderedIds.length) {
        throw new Error('服务器列表已变化，请刷新后重试。')
      }
      const sorted = orderedIds.map((key, sortOrder) => {
        const item = this.get(key)
        return { ...item, row: { ...item.row, sortOrder } }
      })
      return this.commit(sorted, sorted, [], false)
    })
  }

  remove(serverId: string) {
    return this.serialize(async () => {
      const item = this.get(serverId)
      await this.stop(serverId)
      await this.commit(
        this.entries.filter((s) => s !== item),
        [],
        [serverId],
        !!item.server
      )
      this.cache('mcp.tools.' + serverId, [])
      this.status(serverId, 'disabled')
      this.logs.delete(serverId)
    })
  }

  refresh(serverId: string): Promise<void> {
    const current = this.active(serverId)
    if (!current.server) return Promise.resolve()
    const existing = this.refreshes.get(serverId)
    if (existing) return existing.task
    const id = crypto.randomUUID()
    this.status(serverId, 'connecting')
    const task = invoke<Server>('mcp_discover', { id, serverId, config: current.server.config })
      .then((found) =>
        this.serialize(async () => {
          if (this.refreshes.get(serverId)?.id !== id) return
          const active = this.active(serverId)
          const prior = active.server!
          const byName = new Map(prior.tools.map((t) => [t.name, t]))
          for (const tool of found.tools) {
            const original = byName.get(tool.name)
            tool.enabled = !active.row.disabledTools?.includes(tool.name)
            tool.autoApprove = false
            if (!original) continue
            if (
              original.description === tool.description &&
              isEqual(original.parameters, tool.parameters) &&
              isEqual(original.policy, tool.policy)
            ) {
              tool.alias = original.alias
              tool.autoApprove = tool.enabled && original.autoApprove === true
            }
          }
          const next = entry(serverId, metadata(active.row), { ...found, id: serverId, enabled: true })
          if (!isEqual(next.server, prior)) {
            await this.commit(
              this.entries.map((s) => (s === active ? next : s)),
              [next]
            )
          }
          this.status(serverId, 'connected')
          this.log(serverId, '发现 ' + found.tools.length + ' 个工具、' + found.resources.length + ' 个资源。')
          if ([...this.observers.values()].includes(serverId))
            this.bridge.emit('mcp.catalog.changed', { serverId, kind: 'resources' })
        })
      )
      .catch((error) => {
        if (this.refreshes.get(serverId)?.id !== id) return
        this.status(serverId, 'error', String(error))
        this.log(serverId, String(error), 'error')
        throw new Error(String(error))
      })
      .finally(() => {
        if (this.refreshes.get(serverId)?.id === id) this.refreshes.delete(serverId)
      })
    this.refreshes.set(serverId, { id, task })
    return task
  }

  async version(serverId: string, connect = true) {
    const { row, server } = this.get(serverId)
    if (!row.isActive || !server) return null
    if (connect && !this.connected.has(serverId)) await this.refresh(serverId)
    return this.connected.has(serverId) ? (this.get(serverId).server?.version ?? null) : null
  }

  async resources(serverId: string) {
    const current = this.active(serverId)
    if (current.server && !this.connected.has(serverId)) await this.refresh(serverId)
    const { server, row } = this.active(serverId)
    return (
      server?.resources.map((r) => ({
        ...r,
        description: r.description ?? undefined,
        serverId,
        serverName: row.name
      })) ?? []
    )
  }

  private checkObserver(serverId: string, requestId: string) {
    this.active(serverId)
    if (
      this.observers.has(requestId) ||
      this.subscriptions.has(requestId) ||
      this.observers.size + this.subscriptions.size >= 256
    )
      throw new Error('订阅请求重复或已达上限。')
  }

  async observeResource(serverId: string, uri: string, requestId: string) {
    this.checkObserver(serverId, requestId)
    const { server } = this.active(serverId)
    if (!server?.resources.some((r) => r.uri === uri)) throw new Error('请先发现该资源。')
    const entry = { serverId, uri }
    this.subscriptions.set(requestId, entry)
    await this.subscribe(entry, requestId)
  }

  private async subscribe(entry: Observation, requestId: string) {
    if (this.subscribing.has(requestId)) return
    this.subscribing.add(requestId)
    try {
      await this.connectObservation(entry, requestId)
    } finally {
      this.subscribing.delete(requestId)
    }
  }

  private async connectObservation(entry: Observation, requestId: string) {
    const send = (state: string) => this.bridge.emit('mcp.resource.changed', { ...entry, requestId, state })
    send('reconnecting')
    for (const delay of [0, 500, 1000, 2000]) {
      if (delay) await new Promise((resolve) => setTimeout(resolve, delay))
      if (this.subscriptions.get(requestId) !== entry) return
      try {
        const supported = await invoke<boolean>('mcp_observe', { ...entry, id: requestId })
        if (this.subscriptions.get(requestId) !== entry) return
        send(supported ? 'subscribed' : 'unsupported')
        if (!supported) this.subscriptions.delete(requestId)
        else this.status(entry.serverId, 'connected')
        return
      } catch (error) {
        if (this.subscriptions.get(requestId) !== entry) return
        if (delay === 2000) this.log(entry.serverId, String(error), 'error')
      }
    }
    this.subscriptions.delete(requestId)
    send('closed')
  }

  observe(serverId: string, requestId: string) {
    this.checkObserver(serverId, requestId)
    this.observers.set(requestId, serverId)
  }

  async query(
    serverId: string,
    query: { kind: 'prompts' | 'templates' } | { kind: 'prompt'; name: string; args?: Record<string, string> },
    requestId: string = crypto.randomUUID()
  ) {
    const { row, server } = this.active(serverId)
    if (!server) {
      if (query.kind === 'prompt') throw new Error('该服务不提供提示词。')
      return []
    }
    this.previews.set(requestId, serverId)
    try {
      const result = await invoke<unknown>('mcp_prompt', { id: requestId, serverId, query })
      if (query.kind === 'prompt') return result
      const items = result as { name: string; uriTemplate: string }[]
      if (query.kind === 'templates')
        this.templates.set(
          serverId,
          items.map((t) => t.uriTemplate)
        )
      return items.map((item) => ({
        ...item,
        serverId,
        serverName: row.name,
        ...(query.kind === 'prompts' && { id: serverId + ':' + item.name })
      }))
    } finally {
      this.previews.delete(requestId)
    }
  }

  async preview(serverId: string, uri: string, maxChars: number, requestId: string = crypto.randomUUID()) {
    const { row, server } = this.active(serverId)
    const direct = server?.resources.some((r) => r.uri === uri)
    const template = direct
      ? undefined
      : this.templates.get(serverId)?.find((pattern) => {
          try {
            return new UriTemplate(pattern).match(uri) != null
          } catch {
            return false
          }
        })
    if (!direct && !template) throw new Error('找不到该资源，请重新发现。')
    this.previews.set(requestId, serverId)
    try {
      const result = await invoke<{ text: string; totalChars: number; mimeType?: string | null; isBinary: boolean }>(
        'mcp_read',
        { id: requestId, serverId, name: row.name, uri, maxChars, template }
      )
      return { ...result, mimeType: result.mimeType ?? undefined }
    } finally {
      this.previews.delete(requestId)
    }
  }

  async cancel(requestId: string) {
    this.observers.delete(requestId)
    const subscription = this.subscriptions.get(requestId)
    if (subscription) {
      this.subscriptions.delete(requestId)
      await invoke('mcp_unobserve', { serverId: subscription.serverId, id: requestId })
    }
    if (this.previews.delete(requestId)) await invoke('mcp_stop', { id: requestId })
  }

  async stop(serverId: string) {
    const job = this.refreshes.get(serverId)
    this.refreshes.delete(serverId)
    this.templates.delete(serverId)
    const requests = [...this.previews].filter(([, id]) => id === serverId).map(([id]) => this.cancel(id))
    if (job) requests.push(invoke<void>('mcp_stop', { id: job.id }))
    for (const [requestId, entry] of this.subscriptions) {
      if (entry.serverId !== serverId) continue
      requests.push(this.cancel(requestId))
      this.bridge.emit('mcp.resource.changed', { ...entry, requestId, state: 'closed' })
    }
    try {
      await Promise.all(requests)
    } finally {
      if (this.get(serverId).server) await invoke('mcp_disconnect', { serverId })
      this.status(serverId, 'disabled')
    }
  }
}
