import { invoke } from '@tauri-apps/api/core'
import { ArrowLeft, ChevronDown, ChevronRight, Funnel, Inbox, Plus, RefreshCw, Search, Trash2 } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'

import { Button, Dialog, IconButton, SegmentedControl, Switch } from '../shell'

import './mcp.css'

type Endpoint = { type: 'stdio'; command: string; args: string[] } | { type: 'http'; url: string }
type Panel = 'settings' | 'tools' | 'resources'
type Config = { name: string; endpoint: Endpoint; timeoutSecs: number }
type Server = {
  config: Config
  enabled: boolean
  tools: { name: string; alias: string; description: string; parameters: object; enabled: boolean }[]
  resources: { name: string; uri: string; description?: string; mimeType?: string }[]
}

const transports = [
  { value: 'stdio', label: '标准输入输出' },
  { value: 'http', label: '流式 HTTP' }
] as const
const empty: Config = { name: '', endpoint: { type: 'stdio', command: '', args: [] }, timeoutSecs: 60 }
const activity = {
  discover: '正在发现工具和资源…',
  read: '正在读取资源…',
  save: '正在保存…',
  stopping: '正在停止…'
}

function FilterInput({ label, query, onChange }: { label: string; query: string; onChange: (value: string) => void }) {
  const [open, setOpen] = useState(false)
  return open || query ? (
    <input
      type="search"
      className="rs-mcp-search"
      aria-label={label}
      placeholder={label}
      autoFocus
      value={query}
      onChange={(e) => onChange(e.target.value)}
      onBlur={() => setOpen(false)}
      onKeyDown={(e) => {
        if (e.key === 'Escape' && !e.nativeEvent.isComposing) {
          e.preventDefault()
          onChange('')
          setOpen(false)
        }
      }}
    />
  ) : (
    <IconButton label={label} size="sm" onClick={() => setOpen(true)}>
      <Search size={14} />
    </IconButton>
  )
}

function Parameters({ schema }: { schema: object }) {
  const { properties, required } = schema as { properties?: Record<string, unknown>; required?: unknown }
  const entries = properties && typeof properties === 'object' ? Object.entries(properties) : []
  const raw = <pre>{JSON.stringify(schema, null, 2)}</pre>
  if (!entries.length) return raw

  return (
    <>
      <strong>输入模式</strong>
      <dl className="rs-mcp-parameters">
        {entries.map(([name, value]) => {
          const { type, description } = (value ?? {}) as { type?: unknown; description?: unknown }
          return (
            <div key={name}>
              <dt>
                {name}
                {Array.isArray(required) && required.includes(name) && <span>必填</span>}
              </dt>
              <dd>
                {typeof type === 'string' && <code>{type}</code>}
                {typeof description === 'string' && description}
              </dd>
            </div>
          )
        })}
      </dl>
      <details>
        <summary>完整 JSON Schema</summary>
        {raw}
      </details>
    </>
  )
}

function ToolDetails({ tool }: { tool: Server['tools'][number] }) {
  const [open, setOpen] = useState(false)
  const Arrow = open ? ChevronDown : ChevronRight
  return (
    <div className="rs-mcp-details">
      <Button variant="ghost" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Arrow size={14} />
        {tool.name}
      </Button>
      {tool.description && <p>{tool.description}</p>}
      {open && (
        <>
          <code>{tool.alias}</code>
          <Parameters schema={tool.parameters} />
        </>
      )}
    </div>
  )
}

export function Mcp({ embedded = false }: { embedded?: boolean }) {
  const [listing, setListing] = useState(embedded)
  const [serverQuery, setServerQuery] = useState('')
  const [serverFilter, setServerFilter] = useState('all')
  const [toolQuery, setToolQuery] = useState('')
  const [servers, setServers] = useState<Server[]>()
  const [selected, setSelected] = useState('')
  const [config, setConfig] = useState(empty)
  const [discovered, setCatalog] = useState<Server>()
  const [panel, setPanel] = useState<Panel>('settings')
  const [preview, setPreview] = useState<{ uri: string; text?: string; mimeType?: string | null }>()
  const [confirmRemove, setConfirmRemove] = useState(false)
  const [busy, setBusy] = useState<keyof typeof activity>()
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  const request = useRef<string | null>(null)
  const endpoint = config.endpoint
  // Keep the user's tool choices across edits, but only save a catalog for the discovered endpoint.
  const catalog = discovered?.config.endpoint === endpoint ? discovered : undefined

  function select(server?: Server, next: Panel = 'settings') {
    setPanel(next)
    if (server?.config.name !== selected) setToolQuery('')
    setSelected(server?.config.name ?? '')
    setConfig(server?.config ?? empty)
    setCatalog(server)
    setPreview(undefined)
    setConfirmRemove(false)
    setError('')
    setStatus('')
  }

  useEffect(() => {
    let closed = false
    invoke<Server[]>('mcp_servers')
      .then((list) => {
        if (closed) return
        setServers(list)
        if (!embedded) select(list[0])
      })
      .catch((e) => {
        if (!closed) setError(String(e))
      })
    return () => {
      closed = true
      if (request.current) void invoke('mcp_stop', { id: request.current })
      request.current = null
    }
  }, [embedded])

  function edit(update: Partial<Config>) {
    setConfig({ ...config, ...update })
    setStatus('')
    setError('')
    setConfirmRemove(false)
    setPreview(undefined)
  }

  async function run(operation: 'discover' | 'read' | 'save', work: (id: string) => Promise<void>) {
    const id = crypto.randomUUID()
    const saving = operation === 'save'
    request.current = saving ? null : id
    setConfirmRemove(false)
    setBusy(operation)
    setPreview(undefined)
    setStatus('')
    setError('')
    try {
      await work(id)
    } catch (e) {
      if (saving || request.current === id) setError(String(e))
    } finally {
      request.current = null
      setBusy(undefined)
    }
  }

  function stop() {
    const id = request.current
    if (!id) return
    request.current = null
    setBusy('stopping')
    setStatus('已停止。')
    void invoke('mcp_stop', { id }).catch((e) => setError(String(e)))
  }

  const checked = { ...config, name: config.name.trim() }
  const duplicate = servers?.some((s) => s.config.name !== selected && s.config.name === checked.name)
  const validTimeout =
    Number.isInteger(config.timeoutSecs) && config.timeoutSecs > 0 && config.timeoutSecs <= 4294967295
  const valid =
    !!checked.name &&
    !duplicate &&
    validTimeout &&
    !!(endpoint.type === 'stdio' ? endpoint.command : endpoint.url).trim()
  const saved = servers?.find((s) => s.config.name === selected)
  const canRead =
    saved &&
    saved.resources === catalog?.resources &&
    checked.name === saved.config.name &&
    checked.timeoutSecs === saved.config.timeoutSecs

  const changed = catalog && (catalog !== saved || !canRead)

  function discover() {
    void run('discover', async (id) => {
      const input =
        endpoint.type === 'stdio'
          ? { ...checked, endpoint: { ...endpoint, args: endpoint.args.filter((arg) => arg.trim()) } }
          : checked
      const result = await invoke<Server>('mcp_discover', { id, config: input })
      if (request.current !== id) return
      if (discovered) {
        result.enabled = discovered.enabled
        const permissions = new Map(discovered.tools.map((t) => [t.name, t.enabled]))
        for (const tool of result.tools) {
          tool.enabled = permissions.get(tool.name) ?? tool.enabled
        }
      }
      setConfig(input)
      setCatalog({ ...result, config: input })
      setPanel(result.tools.length ? 'tools' : 'resources')
      setStatus('发现完成。请核对权限后保存。')
    })
  }

  function updatePermission(next: Server) {
    if (!servers || !saved || catalog !== saved) {
      setCatalog(next)
      setStatus(saved ? '重新发现的目录尚未保存，原服务设置仍然生效。' : '')
      return
    }
    // Save permissions against the active catalog without committing unrelated draft fields.
    const list = servers.map((server) => (server === saved ? next : server))
    void run('save', async () => {
      await invoke('mcp_save', { list })
      setServers(list)
      setCatalog(next)
      setStatus(changed ? '权限已生效，通用设置尚未保存。' : '设置已保存。')
    })
  }

  function persist(remove = false) {
    if (!servers || (!catalog && !remove)) return
    const list = servers.filter((s) => s !== saved)
    const updated = catalog && !remove ? { ...catalog, config: checked } : undefined
    if (updated) list.splice(saved ? servers.indexOf(saved) : list.length, 0, updated)
    void run('save', async () => {
      await invoke('mcp_save', { list })
      setServers(list)
      select(updated ?? list[0], remove ? 'settings' : panel)
      if (remove && embedded) setListing(true)
      setStatus(remove ? '服务已移除。' : '设置已保存。')
    })
  }

  function read(uri: string) {
    void run('read', async (id) => {
      setPreview({ uri })
      const result = await invoke<{ text: string; mimeType: string | null }>('mcp_read', { id, uri, name: selected })
      if (request.current === id) setPreview({ uri, ...result })
    })
  }

  if (!servers) return error ? <p role="alert">{error}</p> : <p role="status">正在读取 MCP 设置…</p>

  function changePanel(next: Panel) {
    setPanel(next)
    setPreview(undefined)
    setError('')
    setStatus('')
    setConfirmRemove(false)
  }

  function back() {
    select()
    setListing(true)
  }

  const progress = busy && (
    <div className="rs-mcp-row">
      <span role="status">{activity[busy]}</span>
      {(busy === 'discover' || busy === 'read') && <Button onClick={stop}>停止</Button>}
    </div>
  )
  const feedback = progress || (error ? <p role="alert">{error}</p> : status && <p role="status">{status}</p>)

  const create = embedded && !saved && !discovered
  const shown = listing
    ? servers.filter((s) => {
        const status = s.enabled ? 'enabled' : 'disabled'
        return (
          (serverFilter === 'all' || serverFilter === status || serverFilter === s.config.endpoint.type) &&
          s.config.name.toLowerCase().includes(serverQuery.trim().toLowerCase())
        )
      })
    : servers
  const listView = (listing || create) && (
    <section className="rs-mcp">
      <div className="rs-mcp-row rs-mcp-heading">
        <h2 className="rs-mcp-list-title">MCP</h2>
        <label className="rs-mcp-filter">
          <Funnel size={14} aria-hidden />
          <select aria-label="筛选 MCP 服务器" value={serverFilter} onChange={(e) => setServerFilter(e.target.value)}>
            <option value="all">全部</option>
            <option value="enabled">已启用</option>
            <option value="disabled">已停用</option>
            <option value="stdio">STDIO</option>
            <option value="http">流式 HTTP</option>
          </select>
        </label>
        <FilterInput label="搜索 MCP 服务器" query={serverQuery} onChange={setServerQuery} />
        <Button
          variant="primary"
          size="sm"
          disabled={!!busy}
          onClick={() => {
            select()
            setListing(false)
          }}>
          <Plus size={14} />
          添加
        </Button>
      </div>
      {!shown.length && (
        <p className="rs-mcp-empty">
          <Inbox size={32} strokeWidth={1} aria-hidden />
          {servers.length ? '无匹配的服务器' : '暂无 MCP 服务器'}
        </p>
      )}
      {shown.map((server) => (
        <div key={server.config.name} data-slot="mcp-server-row" className="rs-mcp-row rs-mcp-server">
          <Button
            variant="ghost"
            aria-label={server.config.name}
            disabled={!!busy}
            onClick={() => {
              select(server)
              setListing(false)
            }}>
            <span>{server.config.name}</span>
            <span>{server.config.endpoint.type === 'stdio' ? 'STDIO' : '流式 HTTP'}</span>
          </Button>
          <Switch
            label={'向模型提供工具 ' + server.config.name}
            checked={server.enabled}
            disabled={!!busy}
            onChange={(enabled) => {
              const list = servers.map((s) => (s === server ? { ...s, enabled } : s))
              void run('save', async () => {
                await invoke('mcp_save', { list })
                setServers(list)
              })
            }}
          />
        </div>
      ))}
      {listing && feedback}
    </section>
  )
  if (listing) return listView

  const permission = catalog && (
    <div className="rs-mcp-row">
      <span>{catalog.enabled ? '向模型提供工具' : '工具已停用'}</span>
      <Switch
        label="向模型提供工具"
        checked={catalog.enabled}
        onChange={(enabled) => updatePermission({ ...catalog, enabled })}
      />
    </div>
  )
  const filter = toolQuery.trim().toLowerCase()
  const tools =
    panel === 'tools' && catalog
      ? catalog.tools.filter(
          (tool) =>
            !filter || [tool.name, tool.description, tool.alias].some((value) => value.toLowerCase().includes(filter))
        )
      : []
  const editor = (
    <section className="rs-mcp">
      <fieldset hidden={create || (!embedded && !servers.length && !catalog)} disabled={!!busy}>
        {embedded && !create && (
          <div className="rs-mcp-row rs-mcp-heading">
            <IconButton label="返回 MCP 服务器" onClick={back}>
              <ArrowLeft size={16} />
            </IconButton>
            <h2>{config.name || selected}</h2>
            {permission}
          </div>
        )}
        {!embedded && servers.length > 0 && (
          <div className="rs-mcp-row">
            <select
              aria-label="选择 MCP 服务"
              value={selected}
              onChange={(e) => select(servers.find((s) => s.config.name === e.target.value))}>
              <option value="">新增服务</option>
              {servers.map((s) => (
                <option key={s.config.name} value={s.config.name}>
                  {s.config.name}
                  {s.enabled ? '' : '（工具已停用）'}
                </option>
              ))}
            </select>
            <Button onClick={() => select()}>
              <Plus size={14} />
              新增
            </Button>
            {saved && (
              <IconButton label="移除服务" onClick={() => setConfirmRemove(true)}>
                <Trash2 size={15} />
              </IconButton>
            )}
          </div>
        )}
        {confirmRemove && (
          <div className="rs-mcp-row">
            <span>从本机移除「{selected}」的配置？</span>
            <Button onClick={() => setConfirmRemove(false)}>取消</Button>
            <Button variant="destructive" onClick={() => persist(true)}>
              确认移除
            </Button>
          </div>
        )}
        {catalog && (
          <>
            {!embedded && permission}
            <div className="rs-mcp-row rs-mcp-tabs">
              <SegmentedControl<Panel>
                label="MCP 服务器"
                value={panel}
                onChange={changePanel}
                options={[
                  { value: 'settings', label: '通用' },
                  { value: 'tools', label: '工具 (' + catalog.tools.length + ')' },
                  { value: 'resources', label: '资源 (' + catalog.resources.length + ')' }
                ]}
              />
              {panel === 'tools' && !!catalog.tools.length && (
                <FilterInput label="搜索工具" query={toolQuery} onChange={setToolQuery} />
              )}
            </div>
          </>
        )}
      </fieldset>
      {panel === 'settings' && (
        <fieldset disabled={!!busy}>
          {create && <p>填写连接信息后，先发现工具和资源，再核对权限并保存。</p>}
          <SegmentedControl<Endpoint['type']>
            label="传输方式"
            options={transports}
            value={endpoint.type}
            onChange={(type) =>
              edit({ endpoint: type === 'stdio' ? { type, command: '', args: [] } : { type, url: '' } })
            }
          />
          <div className="rs-mcp-fields">
            <label>
              服务名称
              <input
                aria-label="服务名称"
                aria-invalid={duplicate}
                value={config.name}
                placeholder="例如 数学工具"
                onChange={(e) => edit({ name: e.target.value })}
              />
            </label>
            <label>
              请求时限（秒）
              <input
                aria-label="请求时限（秒）"
                type="number"
                min="1"
                max="4294967295"
                step="1"
                aria-invalid={!validTimeout}
                value={config.timeoutSecs || ''}
                onChange={(e) => edit({ timeoutSecs: Number(e.target.value) })}
              />
            </label>
          </div>
          {duplicate && <p role="alert">服务名称重复，请使用不同名称。</p>}
          {!validTimeout && <p role="alert">请求时限应为 1 到 4294967295 之间的整数秒数。</p>}
          <p>连接、发现、读取和调用分别计时。修改时限后，请先保存设置。</p>
          {endpoint.type === 'stdio' ? (
            <>
              <label>
                可执行文件
                <input
                  aria-label="可执行文件"
                  spellCheck={false}
                  placeholder="/usr/bin/python3"
                  value={endpoint.command}
                  onChange={(e) => edit({ endpoint: { ...endpoint, command: e.target.value } })}
                />
              </label>
              <label>
                启动参数（每行一个）
                <textarea
                  aria-label="启动参数（每行一个）"
                  rows={3}
                  spellCheck={false}
                  placeholder="脚本的完整路径"
                  value={endpoint.args.join('\n')}
                  onChange={(e) =>
                    edit({ endpoint: { ...endpoint, args: e.target.value ? e.target.value.split('\n') : [] } })
                  }
                />
              </label>
              <p>发现、读取和批准调用时会在本机启动程序。请只运行可信程序。参数以明文保存，请勿填写密钥。</p>
            </>
          ) : (
            <>
              <label>
                服务地址
                <input
                  type="url"
                  spellCheck={false}
                  placeholder="http://127.0.0.1:8000/mcp"
                  value={endpoint.url}
                  onChange={(e) => edit({ endpoint: { ...endpoint, url: e.target.value } })}
                />
              </label>
              <p>请使用可信服务。地址中不要填写密钥或查询参数。</p>
            </>
          )}
        </fieldset>
      )}
      {panel === 'tools' && catalog && (
        <fieldset disabled={!!busy} className="rs-mcp-catalog">
          <div className="rs-mcp-row">
            <strong>可用工具</strong>
            <span>{catalog.enabled ? `已启用 ${catalog.tools.filter((t) => t.enabled).length} 项` : '工具已停用'}</span>
          </div>
          <p>模型调用前需逐次批准。批准后，工具将收到参数，模型将收到工具结果。</p>
          {!tools.length && <p>{filter ? '无匹配的工具' : '无可用工具'}</p>}
          {tools.map((t) => (
            <div className="rs-mcp-row rs-mcp-tool" key={t.alias}>
              <ToolDetails tool={t} />
              <Switch
                label={'启用 ' + t.name}
                checked={t.enabled}
                disabled={!catalog.enabled}
                onChange={(enabled) =>
                  updatePermission({
                    ...catalog,
                    tools: catalog.tools.map((tool) => (tool === t ? { ...tool, enabled } : tool))
                  })
                }
              />
            </div>
          ))}
        </fieldset>
      )}
      {panel === 'resources' && catalog && (
        <div className="rs-mcp-catalog">
          <strong>可用资源</strong>
          {!catalog.resources.length && <p>无可用资源</p>}
          {catalog.resources.map((r) => {
            const mimeType = preview?.uri === r.uri ? (preview.mimeType ?? r.mimeType) : r.mimeType
            return (
              <div key={r.uri} className="rs-mcp-resource">
                <div className="rs-mcp-row">
                  <div>
                    <strong>{r.name}</strong>
                    <p>{r.uri}</p>
                    {mimeType && (
                      <p>
                        MIME 类型 <code>{mimeType}</code>
                      </p>
                    )}
                    {r.description && <p>{r.description}</p>}
                  </div>
                  <Button size="sm" disabled={!canRead || !!busy} onClick={() => read(r.uri)}>
                    {!canRead ? '保存后读取' : preview?.uri === r.uri && preview.text !== undefined ? '刷新' : '读取'}
                  </Button>
                </div>
                {preview?.uri === r.uri &&
                  (preview.text !== undefined ? <pre role="status">{preview.text || '资源为空。'}</pre> : feedback)}
              </div>
            )
          })}
        </div>
      )}
      {!preview && feedback}
      <div className="rs-mcp-row rs-mcp-actions">
        {embedded && saved && (
          <Button variant="ghost" disabled={!!busy} aria-label="移除服务" onClick={() => setConfirmRemove(true)}>
            <Trash2 size={14} />
            删除
          </Button>
        )}
        {create && (
          <Button disabled={!!busy} onClick={back}>
            取消
          </Button>
        )}
        <Button
          key={catalog ? 'refresh' : 'discover'}
          variant={catalog ? 'secondary' : 'primary'}
          disabled={!!busy || !valid}
          onClick={discover}>
          <RefreshCw size={14} />
          {catalog ? '重新发现' : '发现工具和资源'}
        </Button>
        {changed && <span>尚未保存</span>}
        {catalog && (
          <Button variant="primary" disabled={!!busy || !valid || !changed} onClick={() => persist()}>
            保存设置
          </Button>
        )}
      </div>
    </section>
  )
  return create ? (
    <>
      {listView}
      <Dialog
        title="快速创建"
        width={720}
        onClose={() => {
          stop()
          back()
        }}>
        {editor}
      </Dialog>
    </>
  ) : (
    editor
  )
}
