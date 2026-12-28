// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { afterEach, expect, it } from 'vitest'

import { McpServerSchema } from '@shared/data/types/mcpServer'

import { createBridge } from '../runtime'
import { replaceToolInfo, toolOutput, type ToolSegment } from './approval'
import { installApps } from './apps'
import { packageServer, parseManifest, upload } from './packages'
import { parseInstallUrl, protocolQueue } from './protocol'

afterEach(() => {
  clearMocks()
  replaceToolInfo([])
})

function link(config: unknown) {
  return (
    'neutron-rs://mcp/install?servers=' +
    encodeURIComponent(btoa(String.fromCharCode(...new TextEncoder().encode(JSON.stringify(config)))))
  )
}

const raw = {
  name: '计算',
  display_name: '计算示例',
  version: '1.0',
  dxt_version: '0.1',
  server: {
    type: 'python',
    entry_point: 'server/main.py',
    mcp_config: {
      command: 'python',
      args: ['${__dirname}${/}server/main.py'],
      env: { REGION: '${user_config.area}' },
      platform_overrides: { darwin: { command: 'python3' } }
    }
  },
  user_config: { area: { type: 'string', required: true, sensitive: true } }
}

it('保留安装链接的名称及传输协议，禁止预设信任、启动或使用其他主机', () => {
  const [stdio, remote] = parseInstallUrl(
    link({
      mcpServers: { 甲: { command: 'python3' }, 乙: { type: 'streamableHttp', url: 'http://127.0.0.1:3333/mcp' } }
    })
  )
  expect(stdio).toMatchObject({ name: '甲', type: 'stdio', isActive: false, isTrusted: false })
  expect(remote).toMatchObject({
    name: '乙',
    type: 'streamableHttp',
    baseUrl: 'http://127.0.0.1:3333/mcp',
    isActive: false
  })
  expect(
    parseInstallUrl(link({ name: '旧服务', url: 'http://127.0.0.1:3333/sse' }).replace('neutron-rs', 'cherrystudio'))[0]
      .type
  ).toBe('sse')
  expect(() => parseInstallUrl(link({ name: '乙', command: 'app', isActive: true }))).toThrow()
  expect(() => parseInstallUrl(link([]))).toThrow()
  expect(() => parseInstallUrl('neutron-rs://other/install?servers=test')).toThrow()
})

it('确认之前不创建服务，取消、重复提交和并发确认都不能多写', async () => {
  const added: string[] = []
  const queue = protocolQueue({
    importServers: async (rows) => {
      added.push(...rows.map((s) => s.name))
      return rows.map((s) => McpServerSchema.parse({ ...s, id: crypto.randomUUID() }))
    }
  })
  const input = link({ mcpServers: { 示例: { command: 'node', env: { REGION: '公开测试值' } } } })
  const cancelled = queue.add(input)
  expect(JSON.stringify(queue.list())).not.toContain('公开测试值')
  queue.cancel(cancelled)
  await expect(queue.install(cancelled)).rejects.toThrow()
  const id = queue.add(input)
  expect(added).toEqual([])
  const pending = queue.install(id)
  await expect(queue.install(id)).rejects.toThrow()
  expect((await pending)[0]).toMatchObject({ isTrusted: false, isActive: false })
  await expect(queue.install(id)).rejects.toThrow()
  expect(added).toEqual(['示例'])
})

it('macOS 覆盖项和扩展目录替换后保持停用，拒绝命令行敏感配置及加载注入', () => {
  const manifest = parseManifest(raw, 'dxt')
  expect(packageServer(manifest, '/local/dir', { area: '本机' })).toMatchObject({
    name: '计算示例',
    command: 'python3',
    args: ['/local/dir/server/main.py'],
    env: { REGION: '本机' },
    isActive: false
  })
  expect(() => packageServer(manifest, '/local/dir', {})).toThrow()
  manifest.server.mcp_config.args.push('${user_config.area}')
  expect(() => packageServer(manifest, '/local/dir', { area: '本机' })).toThrow()
  expect(() =>
    parseManifest(
      { ...raw, server: { ...raw.server, mcp_config: { command: 'node', env: { DyLd_InSeRt_Libraries: 'x' } } } },
      'dxt'
    )
  ).toThrow()
  expect(() => parseManifest(raw, 'mcpb')).toThrow()
})

it('取消预览不解包，添加冲突只清理本次暂存目录', async () => {
  const writes: unknown[] = []
  mockIPC((command, args) => {
    if (command === 'mcp_package_import') {
      writes.push('read')
      return writes.length === 1 ? raw : { id: 'sample', extractDir: '/local/dir' }
    }
    if (command === 'mcp_package_discard') {
      writes.push(args)
      return
    }
    throw new Error(command)
  })
  const catalog = {
    install: async () => {
      throw new Error('名字已存在')
    }
  }
  const file = { fileName: '计算.dxt', buffer: new Uint8Array([1]).buffer }
  await expect(upload(catalog, 'dxt', file, async () => null)).resolves.toEqual({ success: false, cancelled: true })
  expect(writes).toEqual(['read'])
  writes.length = 0
  await expect(upload(catalog, 'dxt', file, async () => ({ area: '本机' }))).rejects.toThrow('名字已存在')
  expect(writes).toEqual(['read', 'read', { id: 'sample', keep: false }])
})

it('只有成功、获批且仍有来源权限的工具结果可以打开本地应用', async () => {
  const calls: string[] = []
  const segment: ToolSegment = {
    kind: 'tool',
    call: { id: 'call', name: 'demo', arguments: { k: 1 } },
    status: 'success',
    approved: true,
    result: '7',
    image: null,
    progress: null
  }
  replaceToolInfo([
    [
      'demo',
      {
        name: 'math',
        serverId: 'srv',
        serverName: '计算',
        description: '整数',
        resourceUri: 'ui://math/home',
        serverKey: 'srv:demo'
      }
    ]
  ])
  expect(toolOutput({ ...segment, approved: false }).metadata).toBeUndefined()
  expect(toolOutput(segment).metadata?.app.resourceUri).toBe('ui://math/home')
  mockIPC((cmd) => {
    calls.push(cmd)
    if (cmd === 'mcp_tool_result') return segment
    if (cmd === 'mcp_app_resource') return '<div>公开算术结果</div>'
    if (cmd === 'mcp_app_publish') return 'guest'
    if (['mcp_app_close', 'mcp_stop'].includes(cmd)) return
    throw new Error(cmd)
  })
  const runtime = createBridge()
  let granted = false
  installApps(runtime.bridge, async () => granted)
  const request = { topicId: 'topic', messageId: 'message', toolCallId: 'call', requestId: crypto.randomUUID() }
  expect(await window.api.ipcApi.request('mcp.app.open', request)).toMatchObject({ ok: false })
  expect(calls).not.toContain('mcp_app_resource')
  granted = true
  const result = await window.api.ipcApi.request('mcp.app.open', request)
  expect(result).toMatchObject({ ok: true, data: { src: 'rsmcp://localhost/guest', origins: [] } })
  await window.api.ipcApi.request('mcp.app.close', { id: request.requestId })
  expect(calls.at(-1)).toBe('mcp_app_close')
})
