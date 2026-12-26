import { invoke } from '@tauri-apps/api/core'
import { ArrowLeft, Box, Paintbrush, Cloud, MessageSquareMore, RotateCcw, Settings2, Unplug } from 'lucide-react'
import { type ReactNode, useLayoutEffect, useMemo, useRef, useState } from 'react'

import { Button, Dialog, IconButton, Switch } from '../shell'
import type { ModelConfig, Protocol } from '../types'
import { ApiKey } from './ApiKey'
import { effortOptions, isAstra, temperatureHint } from './effortOptions'
import { ModelList, ProviderList } from './ProviderList'
import { addressError, BASE_URLS, PROTOCOLS, serviceAddress, services } from './providers'

import './settings.css'

export interface AppSettings {
  models: ModelConfig[]
  defaultModel: string
  proxy: string | null
}

function textOnly(model: ModelConfig) {
  return (
    (model.protocol === 'deepSeek' && model.model.trim() === 'deepseek-v4-pro') ||
    (model.protocol === 'openRouter' && model.model.trim() === 'deepseek/deepseek-v4-pro-0813')
  )
}

function acceptsPdf(model: ModelConfig) {
  return model.protocol !== 'deepSeek' && model.protocol !== 'xai'
}

function validate(model: ModelConfig) {
  if (!model.name || !model.endpoint || !model.model) return '请填写显示名称、模型 ID 和接口地址。'
  const endpointError = addressError(model.endpoint)
  if (endpointError) return endpointError
  if (/\s/.test(model.model)) return '模型 ID 不能包含空格。'
  if ([model.maxTokens, model.contextWindow].some((n) => n != null && (!Number.isSafeInteger(n) || n < 1))) {
    return '输出上限和上下文窗口应为正整数，留空使用自动值。'
  }
  if ([model.retries, model.maxToolRounds].some((n) => !Number.isInteger(n) || n < 0 || n > 4294967295)) {
    return '重试次数和工具轮数应为 0 至 4294967295 之间的整数。'
  }
  if (model.temperature != null && !(model.temperature >= 0 && model.temperature <= 2))
    return '温度应介于 0 和 2 之间。'
  if (model.effort && !effortOptions(model).some((option) => option.value === model.effort)) {
    return '当前模型不支持已保存的推理档位，请重新选择。'
  }
  return ''
}

function upstreamRoute(provider: ModelConfig['provider'], upstream: string) {
  const { only, order, allow_fallbacks, ...other } = provider ?? {}
  if (upstream) return { ...other, only: [upstream], order: [upstream], allow_fallbacks: false }
  return Object.keys(other).length ? other : null
}

function newModel(): ModelConfig {
  return {
    id: crypto.randomUUID(),
    name: '',
    protocol: 'chat',
    endpoint: '',
    model: '',
    temperature: null,
    maxTokens: null,
    contextWindow: null,
    effort: null,
    provider: null,
    vision: false,
    pdf: false,
    tools: true,
    retries: 0,
    maxToolRounds: 100
  }
}

type SettingsProps = {
  settings: AppSettings
  onSaved: (settings: AppSettings) => void
  onClose: () => void
  mcp?: ReactNode
  appearance?: ReactNode
}

type Page = 'appearance' | 'services' | 'default' | 'network' | 'mcp'
type Editor = { mode: 'add' | 'service' | 'edit' | 'endpoint'; model: ModelConfig; upstream?: string }

export function Settings({ settings, onSaved, onClose, mcp, appearance }: SettingsProps) {
  const dialog = useRef<HTMLDialogElement>(null)
  const [editingGroups, setEditingGroups] = useState(new Map<string, string>())
  const [page, navigate] = useState<Page>('services')
  const [editor, setEditor] = useState<Editor>()
  const [discard, setDiscard] = useState(false)
  useLayoutEffect(() => {
    const view = dialog.current!
    view.showModal()
    return () => view.close()
  }, [])
  const [draft, setDraft] = useState(settings)
  const [selected, select] = useState(settings.defaultModel)
  const [busy, setBusy] = useState(false)
  const [keyBusy, setKeyBusy] = useState(false)
  const [confirm, setConfirm] = useState(false)
  const [reset, setReset] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState(false)
  const [manual, setManual] = useState(!!settings.proxy)
  const [proxyAddress, setProxyAddress] = useState(settings.proxy ?? '')
  const selectedModel = draft.models.find((m) => m.id === selected)!
  const groups = useMemo(() => services(draft.models, editingGroups), [draft.models, editingGroups])
  const current = groups.find((group) => group.models.includes(selectedModel))!
  const mergeOnSave =
    current.address &&
    groups.some((g) => g !== current && g.protocol === current.protocol && g.address === current.address)
  const baseUrl = BASE_URLS[current.protocol]
  const model = editor?.model ?? selectedModel
  const original = settings.models.find((m) => m.id === selected)
  const sameRoute =
    original && original.endpoint === selectedModel.endpoint && original.protocol === selectedModel.protocol
  const temperature = temperatureHint(model)
  const persistent = isAstra(model) && model.effort === 'pro'
  const optionsForEffort = effortOptions(model)
  const upstreams = Array.isArray(model.provider?.only) ? model.provider.only : []

  function update(patch: Partial<AppSettings>) {
    setSaved(false)
    setError('')
    setDraft({ ...draft, ...patch })
  }

  function change(patch: Partial<ModelConfig>) {
    setError('')
    const next = { ...model, ...patch }
    if (patch.protocol || patch.model != null) {
      if (!effortOptions(next).some((option) => option.value === next.effort)) next.effort = null
      if (textOnly(next)) next.vision = false
      if (
        next.protocol === 'deepSeek' &&
        ['deepseek-flash', 'deepseek-v4-flash', 'deepseek-v4-flash-vision-exp'].includes(next.model)
      ) {
        next.vision = true
      }
    }
    if (editor) setEditor({ ...editor, model: next, upstream: patch.protocol ? undefined : editor.upstream })
  }

  function choose(id: string) {
    setConfirm(false)
    select(id)
  }

  function changeEndpoint(endpoint: string) {
    const links = new Map(editingGroups)
    for (const member of current.models) links.set(member.id, current.models[0].id)
    setEditingGroups(links)
    update({ models: draft.models.map((m) => (current.models.includes(m) ? { ...m, endpoint } : m)) })
  }

  function addEndpoint() {
    const { protocol, model, vision, pdf, tools } = selectedModel
    setError('')
    setEditor({ mode: 'endpoint', model: { ...newModel(), protocol, model, vision, pdf, tools } })
  }

  function edit(id: string) {
    setError('')
    choose(id)
    setEditor({ mode: 'edit', model: draft.models.find((m) => m.id === id)! })
  }

  function cancelEdit() {
    setError('')
    setEditor(undefined)
  }

  function finishEdit() {
    if (!editor) return
    const next = {
      ...model,
      name: model.name.trim() || model.model.trim(),
      model: model.model.trim(),
      endpoint: model.endpoint.trim()
    }
    if (editor.upstream !== undefined) next.provider = upstreamRoute(next.provider, editor.upstream.trim())
    const reason = validate(next)
    if (reason) {
      setError(reason)
      return
    }
    if (
      editor.mode === 'endpoint' &&
      groups.some((g) => g.protocol === next.protocol && g.address === serviceAddress(next.endpoint))
    ) {
      setError('该协议和地址已存在。请在对应服务商下添加模型。')
      return
    }
    if (editor.mode === 'edit' && model === selectedModel && editor.upstream === undefined) {
      cancelEdit()
      return
    }
    const models =
      editor.mode === 'edit' ? draft.models.map((m) => (m.id === next.id ? next : m)) : [...draft.models, next]
    const group = editingGroups.get(selected)
    if (
      editor.mode === 'add' &&
      group &&
      next.endpoint === selectedModel.endpoint &&
      next.protocol === selectedModel.protocol
    ) {
      setEditingGroups(new Map(editingGroups).set(next.id, group))
    }
    update({ models })
    choose(next.id)
    setEditor(undefined)
  }

  function close() {
    if (busy || keyBusy) return
    if (draft !== settings || dialog.current?.querySelector('input[type=password]:invalid')) setDiscard(true)
    else onClose()
  }

  function remove() {
    const models = draft.models.filter((m) => m.id !== selected)
    const defaultModel = selected === draft.defaultModel ? models[0].id : draft.defaultModel
    update({ models, defaultModel })
    choose(defaultModel)
  }

  async function save() {
    if (busy || keyBusy) return
    const models = draft.models.map((m) => ({
      ...m,
      name: m.name.trim(),
      model: m.model.trim(),
      endpoint: m.endpoint.trim(),
      vision: m.vision && !textOnly(m),
      pdf: m.pdf && acceptsPdf(m)
    }))
    for (const item of models) {
      const reason = validate(item)
      if (reason) {
        navigate('services')
        choose(item.id)
        if (!addressError(item.endpoint)) edit(item.id)
        setError(reason)
        return
      }
    }
    if (manual) {
      const reason = proxyAddress.trim()
        ? addressError(proxyAddress.trim(), true)
        : '请填写代理地址，或选择直连或系统代理。'
      if (reason) {
        navigate('network')
        setError(reason)
        return
      }
    }
    setBusy(true)
    setSaved(false)
    setError('')
    try {
      const proxy = manual ? proxyAddress.trim() : draft.proxy
      const result = await invoke<AppSettings>('save_settings', { settings: { ...draft, models, proxy } })
      if (result.proxy) setProxyAddress(result.proxy)
      setEditingGroups(new Map())
      setDraft(result)
      onSaved(result)
      setSaved(true)
    } catch (cause) {
      setError(typeof cause === 'string' ? cause : '设置保存失败，请检查参数。')
    } finally {
      setBusy(false)
    }
  }

  function options() {
    const names = new Set<string>()
    const duplicates = new Set<string>()
    for (const m of draft.models) {
      if (names.has(m.name)) duplicates.add(m.name)
      names.add(m.name)
    }
    return draft.models.map((m, index) => {
      const name = m.name || m.model || '未命名模型'
      const duplicate = duplicates.has(m.name)
      const route = duplicate
        ? ' · ' + PROTOCOLS[m.protocol] + ' · ' + (serviceAddress(m.endpoint) ?? '请检查地址') + ' #' + (index + 1)
        : ''
      return (
        <option key={m.id} value={m.id}>
          {name + route}
        </option>
      )
    })
  }

  function item(id: Page, label: string, icon: ReactNode) {
    return (
      <button
        type="button"
        className="rs-settings-link"
        aria-current={page === id ? 'page' : undefined}
        disabled={busy || keyBusy}
        onClick={() => navigate(id)}>
        {icon}
        {label}
      </button>
    )
  }

  return (
    <dialog
      className="rs-settings"
      ref={dialog}
      aria-label="设置"
      data-ui="settings.view"
      onCancel={(event) => {
        if (event.target !== event.currentTarget) return
        event.preventDefault()
        close()
      }}>
      <header data-tauri-drag-region="">
        <Button variant="ghost" onClick={close} disabled={busy || keyBusy}>
          <ArrowLeft size={16} />
          返回
        </Button>
        {page !== 'mcp' && page !== 'appearance' && (
          <>
            <span className="rs-settings-status" role="status">
              {saved ? '设置已保存' : draft !== settings ? '尚未保存' : ''}
            </span>
            <Button
              form="rs-settings-form"
              type="submit"
              variant={draft !== settings ? 'primary' : 'ghost'}
              disabled={busy || keyBusy}>
              {busy ? '正在保存…' : '保存设置'}
            </Button>
          </>
        )}
      </header>
      <nav aria-label="设置" data-ui="settings.navigation">
        <h2>设置</h2>
        {item('services', '模型服务', <Cloud size={16} />)}
        {item('default', '默认模型', <Box size={16} />)}
        {mcp && (
          <>
            <p>工具</p>
            {item('mcp', 'MCP', <Unplug size={16} />)}
          </>
        )}
        <p>偏好</p>
        {item('network', '通用', <Settings2 size={16} />)}
        {appearance && item('appearance', '外观', <Paintbrush size={16} />)}
      </nav>
      {page === 'appearance' ? (
        appearance
      ) : page === 'mcp' ? (
        <div className="rs-settings-mcp">{mcp}</div>
      ) : (
        <form
          id="rs-settings-form"
          data-ui="settings.content"
          onSubmit={(event) => {
            event.preventDefault()
            void save()
          }}>
          <fieldset disabled={busy || keyBusy}>
            {page === 'services' && (
              <>
                <ProviderList
                  services={groups}
                  current={current}
                  select={choose}
                  add={() => setEditor({ mode: 'service', model: newModel() })}
                />
                <section className="rs-settings-detail" aria-label="模型服务">
                  <h2>{current.name}</h2>
                  {sameRoute ? (
                    <ApiKey key={`key-${selected}`} model={original} onBusy={setKeyBusy} />
                  ) : (
                    <div>
                      <strong>API 密钥</strong>
                      <p className="rs-settings-muted">请先保存新地址，再设置密钥。旧地址的密钥不会转移。</p>
                    </div>
                  )}
                  <div className="rs-service-endpoint">
                    <div className="rs-settings-row">
                      <label htmlFor="rs-service-address">API 地址</label>
                      <button type="button" className="rs-endpoint-add" onClick={addEndpoint}>
                        添加端点
                      </button>
                    </div>
                    <div className="rs-settings-row">
                      <input
                        id="rs-service-address"
                        aria-label="接口地址"
                        value={selectedModel.endpoint}
                        type="url"
                        autoComplete="off"
                        autoCapitalize="none"
                        spellCheck={false}
                        onChange={(e) => changeEndpoint(e.target.value)}
                        placeholder={baseUrl || 'https://api.example.com/v1'}
                      />
                      {baseUrl && current.address !== baseUrl && (
                        <IconButton label="重置 API 地址" onClick={() => setReset(true)}>
                          <RotateCcw size={14} />
                        </IconButton>
                      )}
                    </div>
                    {current.models.length > 1 && (
                      <p className="rs-settings-muted">此地址由下方 {current.models.length} 个模型共用。</p>
                    )}
                    {mergeOnSave && (
                      <p role="status" className="rs-settings-muted">
                        此地址已有相同协议的模型。保存后将合并分组，共用该地址的密钥。
                      </p>
                    )}
                    {/^http:/i.test(selectedModel.endpoint.trim()) && (
                      <p className="rs-settings-muted">HTTP 不加密，密钥和聊天内容可能暴露。请仅用于可信本机服务。</p>
                    )}
                  </div>
                  <ModelList
                    key={`list-${current.models[0].id}`}
                    service={current}
                    canRemove={draft.models.length > 1}
                    add={() =>
                      setEditor({
                        mode: 'add',
                        model: { ...newModel(), protocol: selectedModel.protocol, endpoint: selectedModel.endpoint }
                      })
                    }
                    edit={edit}
                    remove={(id) => {
                      choose(id)
                      setConfirm(true)
                    }}
                  />
                </section>
              </>
            )}
            {page === 'default' && (
              <section className="rs-settings-detail">
                <div className="rs-settings-card">
                  <h2>默认模型</h2>
                  <div className="rs-setting-choice">
                    <span>
                      <MessageSquareMore size={16} />
                      默认助手模型
                    </span>
                    <select
                      aria-label="默认模型"
                      value={draft.defaultModel}
                      onChange={(e) => {
                        update({ defaultModel: e.target.value })
                        choose(e.target.value)
                      }}>
                      {options()}
                    </select>
                  </div>
                </div>
              </section>
            )}
            {page === 'network' && (
              <section className="rs-settings-detail">
                <div className="rs-settings-card">
                  <h2>网络连接</h2>
                  <label className="rs-setting-choice">
                    代理模式
                    <select
                      aria-label="网络代理"
                      value={manual ? 'manual' : draft.proxy == null ? 'system' : 'direct'}
                      onChange={(e) => {
                        setManual(e.target.value === 'manual')
                        update({ proxy: e.target.value === 'system' ? null : '' })
                      }}>
                      <option value="system">使用系统代理</option>
                      <option value="direct">直连</option>
                      <option value="manual">手动设置</option>
                    </select>
                  </label>
                  {manual && (
                    <label>
                      代理地址
                      <input
                        autoCapitalize="none"
                        autoComplete="off"
                        spellCheck={false}
                        value={proxyAddress}
                        placeholder="http://127.0.0.1:7890 或 socks5h://127.0.0.1:1080"
                        onChange={(e) => {
                          setProxyAddress(e.target.value)
                          update({ proxy: e.target.value })
                        }}
                      />
                      <span className="rs-settings-muted">支持 HTTP、HTTPS 和 SOCKS。请勿在地址中填写账号密码。</span>
                    </label>
                  )}
                </div>
              </section>
            )}
          </fieldset>
          {error && !editor && <p role="alert">{error}</p>}
        </form>
      )}
      {editor && (
        <Dialog
          width={editor.mode === 'edit' ? 400 : 480}
          title={{ service: '添加自定义提供商', edit: '编辑模型', endpoint: '添加端点', add: '添加模型' }[editor.mode]}
          onClose={cancelEdit}
          footer={
            <>
              <Button variant="ghost" onClick={cancelEdit}>
                取消
              </Button>
              <Button form="rs-model-editor" type="submit" variant="primary">
                {editor.mode === 'edit' ? '完成' : '添加'}
              </Button>
            </>
          }>
          <form
            noValidate
            id="rs-model-editor"
            className="rs-model-editor"
            data-mode={editor.mode}
            onSubmit={(event) => {
              event.preventDefault()
              finishEdit()
            }}>
            {error && <p role="alert">{error}</p>}
            <div className="rs-settings-grid rs-settings-names">
              <label>
                显示名称
                <input
                  value={model.name}
                  onChange={(e) => change({ name: e.target.value })}
                  placeholder="默认使用模型 ID"
                />
              </label>
              <label>
                供应商与协议
                <select
                  value={model.protocol}
                  onChange={(e) => {
                    const protocol = e.target.value as Protocol
                    change({
                      protocol,
                      endpoint: editor.mode === 'edit' || editor.mode === 'endpoint' ? '' : BASE_URLS[protocol],
                      provider: null,
                      effort: null,
                      pdf: false,
                      vision: false
                    })
                  }}>
                  {Object.entries(PROTOCOLS).map(([id, name]) => (
                    <option key={id} value={id}>
                      {name}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <label>
              模型 ID
              <input
                value={model.model}
                required
                autoCapitalize="none"
                spellCheck={false}
                onChange={(e) => change({ model: e.target.value })}
                placeholder="供应商提供的模型 ID"
              />
            </label>
            <label>
              API 地址
              <input
                value={model.endpoint}
                type="url"
                required
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                onChange={(e) => change({ endpoint: e.target.value })}
                placeholder={BASE_URLS[model.protocol] || 'https://api.example.com/v1'}
              />
              <span className="rs-settings-muted">
                {editor.mode === 'endpoint'
                  ? '新端点和首个模型会单独分组。保存后请为新地址设置密钥，原有模型和密钥保持不变。'
                  : '按协议和地址分组。此处仅更改当前模型，密钥需在保存地址后单独设置。'}
              </span>
            </label>
            <div className="rs-settings-grid rs-settings-divider">
              <label>
                推理档位
                <select value={model.effort ?? ''} onChange={(e) => change({ effort: e.target.value || null })}>
                  {model.effort && !optionsForEffort.some((o) => o.value === model.effort) && (
                    <option disabled value={model.effort}>
                      旧档位不可用，请重选
                    </option>
                  )}
                  {optionsForEffort.map(({ value, label }) => (
                    <option key={value} value={value}>
                      {label}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                输出上限（Token）
                <input
                  type="number"
                  min={1}
                  step={1}
                  placeholder="按模型自动选择"
                  value={model.maxTokens ?? ''}
                  onChange={(e) => change({ maxTokens: e.target.value === '' ? null : e.target.valueAsNumber })}
                />
              </label>
            </div>
            {persistent && <p className="rs-settings-muted">Astra Pro 使用持续推理，不自动重试。</p>}
            {model.protocol === 'openRouter' && (
              <label>
                指定上游
                <input
                  value={editor.upstream ?? (upstreams.length === 1 ? upstreams[0] : '')}
                  placeholder={upstreams.length > 1 ? '输入名称以改用单个上游' : '留空由 OpenRouter 自动选择'}
                  spellCheck={false}
                  autoCapitalize="none"
                  onChange={(e) => setEditor({ ...editor, upstream: e.target.value })}
                />
                {editor.upstream === undefined && upstreams.length > 1 && (
                  <span className="rs-settings-muted">当前上游为 {upstreams.join('、')}。保留原有顺序和回退设置。</span>
                )}
                {(editor.upstream?.trim() ||
                  (editor.upstream === undefined &&
                    upstreams.length === 1 &&
                    model.provider?.allow_fallbacks === false)) && (
                  <span className="rs-settings-muted">只使用指定上游，失败后不切换。</span>
                )}
              </label>
            )}
            <details key={`advanced-${selected}`}>
              <summary>高级参数与模型能力</summary>
              <div className="rs-settings-grid">
                <label>
                  上下文窗口（Token）
                  <input
                    type="number"
                    min={1}
                    step={1}
                    placeholder="自动"
                    value={model.contextWindow ?? ''}
                    onChange={(e) => change({ contextWindow: e.target.value === '' ? null : e.target.valueAsNumber })}
                  />
                </label>
                <label>
                  温度
                  <input
                    type="number"
                    min={0}
                    max={2}
                    step="any"
                    disabled={!!temperature}
                    placeholder={temperature || '模型默认'}
                    value={temperature ? '' : (model.temperature ?? '')}
                    onChange={(e) => change({ temperature: e.target.value === '' ? null : e.target.valueAsNumber })}
                  />
                </label>
                <label>
                  自动重试次数
                  <input
                    type="number"
                    min={0}
                    required
                    step={1}
                    disabled={persistent}
                    value={persistent ? 0 : model.retries}
                    onChange={(e) => change({ retries: Number(e.target.value) })}
                  />
                </label>
                <label>
                  工具轮数上限
                  <input
                    type="number"
                    min={0}
                    required
                    step={1}
                    value={model.maxToolRounds}
                    onChange={(e) => change({ maxToolRounds: Number(e.target.value) })}
                  />
                </label>
              </div>
              <div className="rs-settings-row">
                {(
                  [
                    ['tools', '工具调用', true],
                    ['vision', '图片', !textOnly(model)],
                    ['pdf', 'PDF 原件', acceptsPdf(model)]
                  ] as const
                ).map(([field, label, supported]) => (
                  <div key={field} className="rs-settings-row">
                    <span>{label}</span>
                    <Switch
                      label={label}
                      checked={supported && model[field]}
                      disabled={!supported}
                      onChange={(value) => change({ [field]: value })}
                    />
                  </div>
                ))}
              </div>
            </details>
          </form>
        </Dialog>
      )}
      {reset && (
        <Dialog
          title="重置 API 地址？"
          onClose={() => setReset(false)}
          footer={
            <>
              <Button onClick={() => setReset(false)}>取消</Button>
              <Button
                variant="primary"
                onClick={() => {
                  changeEndpoint(baseUrl)
                  setReset(false)
                }}>
                确认重置
              </Button>
            </>
          }>
          将此处 {current.models.length} 个模型的地址改为 {baseUrl}。保存设置后生效，原地址的密钥不会转移。
        </Dialog>
      )}
      {confirm && (
        <Dialog
          title="移除模型"
          onClose={() => setConfirm(false)}
          footer={
            <>
              <Button onClick={() => setConfirm(false)}>取消</Button>
              <Button variant="destructive" onClick={remove}>
                确认移除
              </Button>
            </>
          }>
          移除「{selectedModel.name}」配置？历史回答和钥匙串条目会保留。
          {selected === draft.defaultModel &&
            '默认模型将改为「' + draft.models.find((m) => m.id !== selected)?.name + '」。'}
        </Dialog>
      )}
      {discard && (
        <Dialog
          title="放弃未保存的更改？"
          onClose={() => setDiscard(false)}
          footer={
            <>
              <Button onClick={() => setDiscard(false)}>继续编辑</Button>
              <Button variant="destructive" onClick={onClose}>
                放弃更改
              </Button>
            </>
          }>
          返回后，未保存的设置和密钥输入会被清空。
        </Dialog>
      )}
    </dialog>
  )
}
