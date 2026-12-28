import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

import {
  ProtocolMcpServerConfigSchema,
  type ProtocolMcpInstallRequest,
  type ProtocolMcpServerInstall
} from '@shared/data/types/mcpProtocolInstall'

import type { Bridge } from '../contract'
import type { Catalog } from './catalog'

function server(value: unknown, name?: string): ProtocolMcpServerInstall {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('MCP 服务配置无效。')
  const { url, ...config } = value as Record<string, unknown>
  if (url !== undefined && config.baseUrl !== undefined && url !== config.baseUrl) throw new Error('MCP 服务地址冲突。')
  if (!config.name && name) config.name = name
  if (url !== undefined) config.baseUrl = url
  const parsed = ProtocolMcpServerConfigSchema.safeParse(config)
  if (!parsed.success) throw new Error('请检查 MCP 服务名称、连接方式、地址或启动命令。')
  return { ...parsed.data, installSource: 'protocol', isTrusted: false, isActive: false, installedAt: Date.now() }
}

export function parseInstallUrl(raw: string) {
  if (raw.length > 128 * 1024) throw new Error('MCP 安装链接过长。')
  const url = new URL(raw)
  if (
    !['neutron-rs:', 'cherrystudio:'].includes(url.protocol) ||
    url.host !== 'mcp' ||
    url.pathname !== '/install' ||
    url.hash ||
    url.username ||
    url.password ||
    url.searchParams.getAll('servers').length !== 1
  ) {
    throw new Error('无效的 MCP 安装链接。')
  }
  let value: unknown
  try {
    const decoded = atob(
      url.searchParams.get('servers')!.replaceAll(' ', '+').replaceAll('-', '+').replaceAll('_', '/')
    )
    value = JSON.parse(
      new TextDecoder('utf-8', { fatal: true }).decode(Uint8Array.from(decoded, (ch) => ch.charCodeAt(0)))
    )
  } catch {
    throw new Error('无法解码 MCP 服务配置。')
  }
  const list = value && typeof value === 'object' && 'mcpServers' in value ? value.mcpServers : undefined
  const entries = Array.isArray(list) ? list : Array.isArray(value) ? value : undefined
  const servers = entries
    ? entries.map((item) => server(item))
    : list && typeof list === 'object'
      ? Object.entries(list).map(([key, item]) => server(item, key))
      : [server(value)]
  if (!servers.length || servers.length > 64) throw new Error('每次可导入 1 至 64 个 MCP 服务。')
  return servers
}

function preview(s: ProtocolMcpServerInstall): ProtocolMcpServerInstall {
  const masked = (fields?: Record<string, string>) =>
    fields && Object.fromEntries(Object.keys(fields).map((key) => [key, '••••••']))
  return s.type === 'stdio' ? { ...s, env: masked(s.env) } : { ...s, headers: masked(s.headers) }
}

export function protocolQueue(catalog: Pick<Catalog, 'importServers'>) {
  const requests = new Map<string, ProtocolMcpInstallRequest>()
  const busy = new Set<string>()
  return {
    add(raw: string) {
      if (requests.size >= 16) throw new Error('请先完成已有的 MCP 安装确认。')
      const requestId = crypto.randomUUID()
      requests.set(requestId, { requestId, servers: parseInstallUrl(raw) })
      return requestId
    },
    list: () => [...requests.values()].map(({ requestId, servers }) => ({ requestId, servers: servers.map(preview) })),
    cancel(id: string) {
      if (busy.has(id)) throw new Error('正在保存此配置。')
      requests.delete(id)
    },
    async install(id: string) {
      const request = requests.get(id)
      if (!request || busy.has(id)) throw new Error('安装请求已结束或正在处理。')
      busy.add(id)
      try {
        const added = await catalog.importServers(request.servers)
        requests.delete(id)
        return added
      } finally {
        busy.delete(id)
      }
    }
  }
}

export function installProtocol(bridge: Bridge, catalog: Catalog) {
  const queue = protocolQueue(catalog)
  const previewUrl = async (value: string) => {
    const requestId = queue.add(value)
    const reply = await window.api.ipcApi.request('navigation.open_route_in_main', {
      path: '/settings/mcp/servers?protocolInstallRequestId=' + requestId
    })
    if (!reply || typeof reply !== 'object' || !('ok' in reply) || !reply.ok) {
      queue.cancel(requestId)
      throw new Error('无法打开 MCP 设置。')
    }
  }
  bridge.expose('rsMcp', { previewUrl })
  bridge.rpc('mcp.protocol_install.list_pending', queue.list)
  bridge.rpc('mcp.protocol_install.install', ({ requestId }) => queue.install(requestId))
  bridge.rpc('mcp.protocol_install.cancel', ({ requestId }) => queue.cancel(requestId))
  bridge.ready(async () => {
    const drain = async () => {
      for (const url of await invoke<string[]>('mcp_protocol_drain')) {
        try {
          await previewUrl(url)
        } catch {
          const { toast } = await import('@renderer/services/toast')
          toast.error('无法读取 MCP 安装链接，请检查配置。')
        }
      }
    }
    const unlisten = await listen('mcp-install-available', () => void drain())
    window.addEventListener('pagehide', unlisten, { once: true })
    await drain()
  })
}
