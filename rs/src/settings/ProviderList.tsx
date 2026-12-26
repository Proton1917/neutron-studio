import { ChevronDown, Cloud, Eye, FileText, Lightbulb, Minus, Plus, Search, Settings2, Wrench, X } from 'lucide-react'
import { useState } from 'react'

import anthropic from '../../../packages/ui/icons/providers/light/anthropic.svg'
import deepSeek from '../../../packages/ui/icons/providers/light/deepseek.svg'
import xai from '../../../packages/ui/icons/providers/light/grok.svg'
import responses from '../../../packages/ui/icons/providers/light/openai.svg'
import openRouter from '../../../packages/ui/icons/providers/light/openrouter.svg'
import { Button, IconButton } from '../shell'
import type { ModelConfig, Protocol } from '../types'
import { effortOptions } from './effortOptions'
import { PROTOCOLS, type Service } from './providers'

const ICONS = { anthropic, deepSeek, xai, responses, openRouter, chat: '' }
const FAMILIES: Record<string, Protocol> = {
  anthropic: 'anthropic',
  deepseek: 'deepSeek',
  grok: 'xai',
  'x-ai': 'xai',
  openai: 'responses'
}

function Logo({ protocol }: { protocol: Protocol }) {
  return ICONS[protocol] ? (
    <img className="rs-service-logo" width={24} height={24} src={ICONS[protocol]} alt="" />
  ) : (
    <Cloud size={24} />
  )
}

type ListProps = {
  services: Service[]
  current: Service
  select: (id: string) => void
  add: () => void
}

export function ProviderList({ services, current, select, add }: ListProps) {
  const [query, search] = useState('')
  const visible = services.filter((service) =>
    (service.name + ' ' + PROTOCOLS[service.protocol]).toLowerCase().includes(query.toLowerCase().trim())
  )
  return (
    <aside className="rs-services" aria-label="模型平台">
      <div className="rs-service-search">
        <Search size={14} />
        <input
          type="search"
          aria-label="搜索模型平台"
          placeholder="搜索模型平台…"
          value={query}
          onChange={(e) => search(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return
            if (e.key === 'Escape' && query) {
              e.preventDefault()
              search('')
            }
            if (e.key === 'Enter') {
              e.preventDefault()
              if (visible.length) select(visible[0].models[0].id)
            }
          }}
        />
      </div>
      <div className="rs-services-list">
        {visible.map((service) => (
          <button
            key={service.models[0].id}
            type="button"
            title={service.name}
            aria-current={service === current ? 'true' : undefined}
            className="rs-settings-link"
            onClick={() => select(service.models[0].id)}>
            <Logo protocol={service.protocol} />
            <span>{service.name}</span>
          </button>
        ))}
        {!visible.length && (
          <p className="rs-settings-muted" role="status">
            没有找到模型平台
          </p>
        )}
      </div>
      <button type="button" className="rs-service-add" onClick={add}>
        <Plus size={14} />
        添加服务商
      </button>
    </aside>
  )
}

function ModelRow({ model, family }: { model: ModelConfig; family: string }) {
  const efforts = effortOptions(model)
  return (
    <>
      <Logo protocol={FAMILIES[family] || model.protocol} />
      <span className="rs-model-name">{model.name}</span>
      <span className="rs-model-badges">
        {model.vision && (
          <span title="图片">
            <Eye size={12} />
          </span>
        )}
        {efforts.length > 1 && (
          <span title="推理">
            <Lightbulb size={12} />
          </span>
        )}
        {model.tools && (
          <span title="工具调用">
            <Wrench size={12} />
          </span>
        )}
        {model.pdf && (
          <span title="PDF 原件">
            <FileText size={12} />
          </span>
        )}
        {efforts.some((option) => option.value === 'pro') && <span title="支持 Pro">Pro</span>}
      </span>
    </>
  )
}

type ModelListProps = {
  service: Service
  canRemove: boolean
  add: () => void
  edit: (id: string) => void
  remove: (id: string) => void
}

export function ModelList({ service, canRemove, add, edit, remove }: ModelListProps) {
  const [query, search] = useState<string>()
  const groups = new Map<string, ModelConfig[]>()
  for (const model of service.models) {
    if (query && !(model.name + ' ' + model.model).toLowerCase().includes(query.toLowerCase().trim())) continue
    const family = model.model.includes('/') ? model.model.split('/')[0] : service.name.split(' · ')[0]
    const rows = groups.get(family)
    if (rows) rows.push(model)
    else groups.set(family, [model])
  }
  return (
    <section className="rs-service-models" aria-label="模型">
      <div className="rs-settings-row">
        {query === undefined ? (
          <>
            <strong>模型</strong>
            <IconButton label="搜索模型" size="sm" onClick={() => search('')}>
              <Search size={14} />
            </IconButton>
          </>
        ) : (
          <>
            <input
              type="search"
              autoFocus
              aria-label="搜索模型"
              placeholder="搜索模型名称或 ID"
              value={query}
              onChange={(e) => search(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return
                if (e.key === 'Escape') {
                  e.preventDefault()
                  search(undefined)
                }
                if (e.key === 'Enter') e.preventDefault()
              }}
            />
            <IconButton label="关闭模型搜索" onClick={() => search(undefined)}>
              <X size={14} />
            </IconButton>
          </>
        )}
        <Button className="rs-model-add" onClick={add}>
          <Plus size={14} />
          添加模型
        </Button>
      </div>
      {!groups.size && (
        <p role="status" className="rs-settings-muted">
          没有找到模型
        </p>
      )}
      {Array.from(groups, ([family, rows]) => (
        <details key={family} open className="rs-model-group">
          <summary>
            <ChevronDown size={15} />
            {family}
          </summary>
          {rows.map((model) => (
            <div key={model.id} className="rs-service-model">
              <button
                type="button"
                title={model.model}
                aria-label={'编辑模型 ' + model.name}
                onClick={() => edit(model.id)}>
                <ModelRow model={model} family={family} />
                <Settings2 size={16} />
              </button>
              {canRemove && (
                <IconButton size="sm" label={'移除模型 ' + model.name} onClick={() => remove(model.id)}>
                  <Minus size={16} />
                </IconButton>
              )}
            </div>
          ))}
        </details>
      ))}
    </section>
  )
}
