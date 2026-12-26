import {
  Box,
  Check,
  ChevronDown,
  Eye,
  FileText,
  Gauge,
  Lightbulb,
  Search,
  SlidersHorizontal,
  Wrench,
  X
} from 'lucide-react'
import { type KeyboardEvent, type ReactNode, type RefObject, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

import claude from '../../../packages/ui/icons/models/light/claude.svg'
import deepseek from '../../../packages/ui/icons/models/light/deepseek.svg'
import grok from '../../../packages/ui/icons/models/light/grok.svg'
import openai from '../../../packages/ui/icons/models/light/openai.svg'

import '../../../src/renderer/components/ModelSelector/ModelSelector.css'
import { effortOptions, isAstra } from '../settings/effortOptions'
import { Button, IconButton, ModelSlot } from '../shell'
import type { ModelConfig } from '../types'
import { supportsPdf } from './attachments'
import { useImeEnter } from './useImeEnter'

const protocolNames = {
  deepSeek: '深度求索',
  openRouter: 'OpenRouter',
  anthropic: 'Anthropic',
  responses: 'OpenAI',
  xai: 'Grok',
  chat: 'OpenAI 兼容'
} as const

export interface Selection {
  mode: 'single' | 'parallel' | 'pro'
  multi?: boolean
  choices: { id: string; effort?: string | null }[]
}

function nativePro(model: ModelConfig) {
  const slug = model.model.replace(/(?::free|\(free\)|:cloud)$/i, '')
  return /(?:^|\/)(?:gpt|o3)(?:-[^/]*)?-pro(?:-|$)/i.test(slug)
}

function validEffort(model: ModelConfig, effort = model.effort) {
  return !effort || effortOptions(model).some((option) => option.value === effort)
}

// Show the catalog position without turning a provider default into an explicit request parameter.
function displayedEffort(model: ModelConfig) {
  if (model.effort) return model.effort
  if (isAstra(model)) return 'medium'
  if (
    model.protocol === 'deepSeek' ||
    (model.protocol === 'openRouter' && /^deepseek\/deepseek-(?:v4|flash)/.test(model.model))
  )
    return 'high'
  return null
}

export function resolveSelection(models: ModelConfig[], selection: Selection) {
  const selected = selection.choices.flatMap(({ id, effort }) => {
    const model = models.find((m) => m.id === id)
    if (!model) return []
    return [effort === undefined ? model : { ...model, effort }]
  })
  let warning = ''
  if (selected.length !== selection.choices.length) warning = '模型配置已更改，请重新选择模型。'
  else if (selected.some((model) => !validEffort(model))) warning = '当前模型不支持原推理档位，请重新选择。'
  else if (selection.mode === 'parallel' && selected.length < 2) warning = '请至少选择两个模型。'
  else if (!selected.length) warning = '请选择模型。'
  else if (selection.mode === 'pro' && selected.some((m) => m.effort === 'pro' || nativePro(m))) {
    warning = '模型自身的 Pro 与多路径协同不能同时启用。请调整推理档位或更换模型。'
  }
  return { selected, warning }
}

function ModelIcon({ model }: { model: ModelConfig }) {
  const slug = model.model.toLowerCase().split('/').at(-1)!
  const icon = slug.startsWith('deepseek')
    ? deepseek
    : slug.startsWith('claude')
      ? claude
      : slug.startsWith('grok')
        ? grok
        : /^(?:gpt|o[134])/.test(slug)
          ? openai
          : null
  return icon ? <img alt="" width={20} height={20} src={icon} /> : <Box size={16} />
}

interface PanelProps {
  anchor: RefObject<HTMLButtonElement | null>
  title: string
  above?: boolean
  onClose: () => void
  children: ReactNode
}

function Panel({ anchor, title, above, onClose, children }: PanelProps) {
  const ref = useRef<HTMLDialogElement>(null)
  useLayoutEffect(() => {
    const dialog = ref.current!
    function place() {
      const rect = anchor.current!.getBoundingClientRect()
      const left = above ? rect.right - dialog.offsetWidth : rect.left
      dialog.style.left = Math.max(8, Math.min(left, innerWidth - dialog.offsetWidth - 8)) + 'px'
      dialog.style[above ? 'bottom' : 'top'] = (above ? innerHeight - rect.top : rect.bottom) + 6 + 'px'
      dialog.style.maxHeight = Math.max(144, (above ? rect.top : innerHeight - rect.bottom) - 14) + 'px'
    }
    dialog.showModal()
    place()
    dialog.querySelector<HTMLInputElement>('input')?.focus({ preventScroll: true })
    window.addEventListener('resize', place)
    return () => {
      window.removeEventListener('resize', place)
      dialog.close()
    }
  }, [anchor, above])
  return createPortal(
    <dialog
      ref={ref}
      className={'rs-input-panel ' + (above ? 'rs-response' : 'model-picker')}
      data-selector-shell-content=""
      aria-label={title}
      onKeyDownCapture={(event) => {
        if (event.key !== 'Escape' || event.nativeEvent.isComposing || event.keyCode === 229) return
        event.preventDefault()
        event.stopPropagation()
        onClose()
      }}
      onCancel={(e) => {
        e.preventDefault()
        onClose()
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose()
      }}>
      {children}
    </dialog>,
    document.body
  )
}

interface PickerProps {
  models: ModelConfig[]
  selected: ModelConfig[]
  selection: Selection
  onChange: (selection: Selection) => void
  onSettings: () => void
  disabled?: boolean
  focus: () => void
}

const filters = [
  { label: '视觉', Icon: Eye, match: (m: ModelConfig) => m.vision },
  { label: '推理', Icon: Lightbulb, match: (m: ModelConfig) => effortOptions(m).length > 1 },
  { label: '工具', Icon: Wrench, match: (m: ModelConfig) => m.tools },
  { label: 'PDF', Icon: FileText, match: supportsPdf },
  {
    label: '原生 Pro',
    match: (m: ModelConfig) => nativePro(m) || effortOptions(m).some((option) => option.value === 'pro')
  },
  { label: '协作 Pro', match: (m: ModelConfig) => !nativePro(m) }
]

export function ModelPicker({
  models,
  selected,
  selection,
  onChange,
  onSettings,
  disabled,
  focus,
  anchor
}: PickerProps & Pick<PanelProps, 'anchor'>) {
  const [open, setOpen] = useState(false)
  const multi = selection.multi || selected.length > 1
  const [query, setQuery] = useState('')
  const [tags, setTags] = useState<string[]>([])
  const [active, setActive] = useState('')
  const first = selected[0]
  const name = selected.map((m) => m.name).join('、') || '选择模型'
  const protocol =
    first &&
    (models.some((m) => m.name === first.name && m.id !== first.id)
      ? new URL(first.endpoint).host
      : protocolNames[first.protocol])
  const groups = !open
    ? []
    : Object.entries(protocolNames)
        .map(([id, label]) => ({
          label,
          list: models.filter(
            (m) =>
              m.protocol === id &&
              [label, m.name, m.model, m.protocol, m.endpoint].some((value) =>
                value.toLowerCase().includes(query.trim().toLowerCase())
              ) &&
              filters.every((filter) => !tags.includes(filter.label) || filter.match(m))
          )
        }))
        .filter((group) => group.list.length)
  const visible = groups.flatMap((group) => group.list)
  const index = Math.max(
    0,
    visible.findIndex((m) => m.id === active)
  )
  const focusedId = visible[index] && 'rs-model-' + visible[index].id
  useLayoutEffect(() => {
    if (focusedId) document.getElementById(focusedId)?.scrollIntoView?.({ block: 'nearest' })
  }, [focusedId])

  function close() {
    setOpen(false)
    focus()
  }
  function pick(model: ModelConfig) {
    const choice = selection.choices.find((c) => c.id === model.id)
    const item = choice && validEffort(model, choice.effort) ? choice : { id: model.id }
    if (!multi) {
      onChange({ mode: 'single', choices: [item] })
      close()
      return
    }
    const current = selection.choices.filter((c) => models.some((m) => m.id === c.id))
    const choices = choice ? current.filter((c) => c !== choice) : [...current, item]
    onChange({ mode: choices.length > 1 ? 'parallel' : 'single', multi: true, choices })
    setActive(model.id)
  }
  function search(value: string) {
    setQuery(value)
    setActive('')
  }
  const { onKeyDown, ...composition } = useImeEnter(() => {
    if (visible[index]) pick(visible[index])
  }, search)
  function navigate(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === 'Enter') return onKeyDown(event)
    if (!visible.length || event.nativeEvent.isComposing || event.keyCode === 229) return
    const { key } = event
    if (!['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown'].includes(key)) return
    event.preventDefault()
    const next =
      key === 'PageUp'
        ? Math.max(index - 12, 0)
        : key === 'PageDown'
          ? Math.min(index + 12, visible.length - 1)
          : (index + (key === 'ArrowUp' ? -1 : 1) + visible.length) % visible.length
    setActive(visible[next].id)
  }

  return (
    <>
      <ModelSlot>
        <Button
          ref={anchor}
          data-model-picker-trigger={first ? 'selected' : 'empty'}
          className="rs-composer-model"
          aria-label="选择模型"
          aria-keyshortcuts="Meta+Shift+M"
          aria-haspopup="dialog"
          aria-expanded={open}
          title={name}
          disabled={disabled}
          onClick={() => {
            setQuery('')
            setTags([])
            setActive(first?.id ?? '')
            setOpen(true)
          }}>
          {selected.slice(0, 5).map((model) => (
            <ModelIcon key={model.id} model={model} />
          ))}
          {selected.length < 2 && <span>{name}</span>}
          {selected.length === 1 && <small>{protocol}</small>}
          {selected.length > 5 && <small>+{selected.length - 5}</small>}
          <ChevronDown size={14} />
        </Button>
      </ModelSlot>
      {open && !disabled && (
        <Panel anchor={anchor} title="选择模型" onClose={close}>
          <div data-selector-shell-panel="">
            <div data-selector-shell-chrome="search">
              <label>
                <Search size={14} />
                <input
                  type="search"
                  aria-label="搜索模型"
                  placeholder="搜索模型..."
                  value={query}
                  aria-controls="rs-picker-models"
                  aria-activedescendant={focusedId}
                  onChange={(event) => search(event.target.value)}
                  onKeyDown={navigate}
                  {...composition}
                />
              </label>
              <Button
                size="sm"
                aria-pressed={multi}
                onClick={() => {
                  if (multi && selection.choices.length > 1) {
                    onChange({ mode: 'single', choices: selection.choices.filter((c) => c.id === first?.id) })
                  } else {
                    onChange({ ...selection, multi: !multi })
                  }
                }}>
                多选
              </Button>
            </div>
            <div data-selector-shell-chrome="filter">
              {filters.map(({ label, Icon }) => (
                <button
                  key={label}
                  type="button"
                  aria-pressed={tags.includes(label)}
                  onClick={() => setTags(tags.includes(label) ? tags.filter((t) => t !== label) : [...tags, label])}>
                  {Icon && <Icon size={11} />}
                  {label}
                </button>
              ))}
            </div>
            <div
              id="rs-picker-models"
              className="rs-picker-list"
              role="listbox"
              aria-label="模型"
              aria-multiselectable={multi}>
              {!visible.length && (
                <p role="status">{models.length ? '未找到匹配的模型' : '请先在模型设置中添加模型。'}</p>
              )}
              {groups.map((group) => (
                <div key={group.label} role="group" aria-label={group.label}>
                  <div data-model-picker-group="">{group.label}</div>
                  {group.list.map((model) => {
                    const selectedModel = selected.some((m) => m.id === model.id)
                    const capabilities = filters.filter((f) => f.match(model))
                    const hasPro = capabilities.some((f) => f.label === '原生 Pro')
                    const duplicate = models.some((m) => m.id !== model.id && m.name === model.name)
                    return (
                      <button
                        key={model.id}
                        id={'rs-model-' + model.id}
                        data-model-selector-row=""
                        className="rs-picker-item"
                        role="option"
                        type="button"
                        aria-selected={selectedModel}
                        aria-label={model.name + (duplicate ? ' · ' + new URL(model.endpoint).host : '')}
                        title={[model.model, new URL(model.endpoint).host, ...capabilities.map((f) => f.label)].join(
                          ' · '
                        )}
                        data-focused={visible[index] === model}
                        onClick={() => pick(model)}>
                        {multi && <span className="rs-multi-check">{selectedModel && <Check size={12} />}</span>}
                        <ModelIcon model={model} />
                        <span className="rs-model-name">
                          {model.name}
                          {duplicate && ' · ' + new URL(model.endpoint).host}
                        </span>
                        {capabilities.map(
                          ({ label, Icon }) =>
                            Icon && (
                              <i key={label} title={label}>
                                <Icon size={10} />
                              </i>
                            )
                        )}
                        {hasPro && <i>Pro</i>}
                        {!multi && selectedModel && <Check size={14} />}
                      </button>
                    )
                  })}
                </div>
              ))}
            </div>
            <footer>
              <Button
                variant="ghost"
                size="sm"
                onClick={() => {
                  setOpen(false)
                  onSettings()
                }}>
                <SlidersHorizontal size={14} />
                配置自定义模型
              </Button>
              {multi && <span>并排回答将分别计费</span>}
              <IconButton label="关闭模型选择" size="sm" onClick={close}>
                <X size={14} />
              </IconButton>
            </footer>
          </div>
        </Panel>
      )}
    </>
  )
}

export function ResponseSettings({
  selected,
  selection,
  disabled,
  onChange,
  focus
}: Omit<PickerProps, 'models' | 'onSettings'>) {
  const anchor = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)
  if (!selected.length) return null
  const parallel = selected.length > 1
  const pro = selection.mode === 'pro'
  const label = parallel
    ? '并排回答'
    : pro
      ? '协作 Pro'
      : selected[0].effort === 'pro'
        ? 'Pro'
        : selected[0].effort || '默认'
  function close() {
    setOpen(false)
    focus()
  }
  return (
    <>
      <Button
        ref={anchor}
        className="model-speed-trigger"
        variant="ghost"
        aria-label="响应设置"
        aria-haspopup="dialog"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen(true)}>
        <Gauge size={16} />
        <span data-pro={label === 'Pro' || pro}>{label}</span>
        <ChevronDown size={13} />
      </Button>
      {open && !disabled && (
        <Panel anchor={anchor} title="响应设置" above onClose={close}>
          <div>
            {selected.map((model, index) => {
              const options = effortOptions(model)
              const levels = options.filter((o) => o.value)
              const current = displayedEffort(model)
              const step = Math.max(
                0,
                levels.findIndex((o) => o.value === current)
              )
              const set = (effort: string | null) =>
                onChange({
                  ...selection,
                  mode: parallel ? 'parallel' : pro && effort && effort !== 'pro' ? 'pro' : 'single',
                  choices: selection.choices.map((c) => (c.id === model.id ? { ...c, effort } : c))
                })
              return (
                <section key={model.id}>
                  {parallel && <strong>{model.name}</strong>}
                  <div>
                    推理强度{' '}
                    <b data-pro={model.effort === 'pro'}>{model.effort === 'pro' ? 'Pro' : model.effort || '默认'}</b>
                    {(model.effort || pro) && (
                      <Button size="sm" variant="ghost" onClick={() => set(null)}>
                        默认
                      </Button>
                    )}
                    {levels.some((o) => o.value === 'none') && (
                      <Button size="sm" variant="ghost" onClick={() => set('none')}>
                        {options.find((o) => o.value === 'none')?.label}
                      </Button>
                    )}
                    {!index && (
                      <IconButton label="关闭响应设置" size="sm" onClick={close}>
                        <X size={14} />
                      </IconButton>
                    )}
                  </div>
                  {levels.length > 1 && (
                    <>
                      <div className="rs-effort-labels">
                        {levels.map(({ value, label }) => (
                          <button
                            type="button"
                            key={value}
                            aria-pressed={model.effort === value}
                            onClick={() => set(value)}>
                            {value === 'pro' ? label : value}
                          </button>
                        ))}
                      </div>
                      <input
                        type="range"
                        aria-label={model.name + ' 推理档位'}
                        min={0}
                        max={levels.length - 1}
                        value={step}
                        data-pro={model.effort === 'pro'}
                        aria-valuetext={model.effort || (current ? '默认 · ' + current : '默认')}
                        onChange={(event) => set(levels[Number(event.target.value)].value)}
                      />
                    </>
                  )}
                  {!parallel && !nativePro(model) && (
                    <div className="rs-pro-switch">
                      <Button
                        size="sm"
                        aria-pressed={pro}
                        disabled={model.effort === 'pro'}
                        onClick={() => onChange({ ...selection, mode: pro ? 'single' : 'pro' })}>
                        多路径协同
                      </Button>
                      <small>
                        {model.effort === 'pro'
                          ? '模型自身的 Pro 与协同不能同时启用。'
                          : '分路推理后汇总，可能增加用量。'}
                      </small>
                    </div>
                  )}
                </section>
              )
            })}
          </div>
        </Panel>
      )}
    </>
  )
}
