import { invoke } from '@tauri-apps/api/core'
import { ArrowRight, ChevronDown, Clock3, CornerDownLeft, MessageSquare, Search, Sparkles, X } from 'lucide-react'
import { Fragment, type KeyboardEvent, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

import type { LibraryIndex } from '../library/Library'
import { Button, IconButton, SegmentedControl } from '../shell'
import { type Filter, type Row, type Scope, type SearchHit, searchRows, startTime, times } from './results'
import { SearchPreview } from './SearchPreview'

import './search.css'

export { useRecentTopic } from './results'

interface Props {
  library: LibraryIndex
  onOpen: (topicId: string, messageId?: string) => void
  onAssistant: (id: string) => void
  onClose: () => void
}

const scopes = [
  { value: 'all', label: '全部' },
  { value: 'messages', label: '消息' }
] as const
const categories = [
  { value: 'topic', label: '对话' },
  { value: 'assistant', label: '助手' }
] as const
const hint = '输入关键词搜索对话、助手和消息'
const relative = new Intl.RelativeTimeFormat('zh-CN', { numeric: 'auto' })

function Time({ stamp }: { stamp: number }) {
  const delta = stamp - Date.now()
  const units = [
    [60, 'minute'],
    [24, 'hour'],
    [30, 'day'],
    [12, 'month'],
    [Infinity, 'year']
  ] as const
  let value = Math.abs(delta) / 60000
  for (const [limit, unit] of units) {
    const n = Math.round(value)
    if (n < limit)
      return <time title={new Date(stamp).toLocaleString()}>{relative.format(n * Math.sign(delta), unit)}</time>
    value /= limit
  }
}

function Highlight({ text, query }: { text: string; query: string }) {
  if (!query) return text
  const expression = new RegExp('(' + query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ')', 'gi')
  return text.split(expression).map((s, i) => (i % 2 ? <mark key={i}>{s}</mark> : s))
}

function RowContent({ item, query, jump }: { item: Row; query: string; jump: Props['onOpen'] }) {
  switch (item.kind) {
    case 'topic':
      return (
        <>
          <span className="search-icon">
            <MessageSquare size={16} />
          </span>
          <strong>
            <Highlight text={item.topic.title} query={query} />
          </strong>
          <small>
            {item.name}
            {item.topic.archived && ' · 已归档'}
          </small>
          {query && <Time stamp={item.topic.updatedAt} />}
        </>
      )
    case 'assistant':
      return (
        <>
          <span className="search-icon">
            <Sparkles size={16} />
          </span>
          <strong>
            <Highlight text={item.assistant.name} query={query} />
            <small>助手</small>
          </strong>
          <Time stamp={item.assistant.createdAt} />
        </>
      )
    case 'message':
      return (
        <>
          <span className="search-snippet">
            <b>{item.hit.role === 'user' ? '用户' : '助手'}: </b>
            <Highlight text={item.hit.snippet} query={query} />
          </span>
          <Time stamp={item.hit.createdAt} />
          <IconButton
            size="sm"
            label="跳转到消息"
            tabIndex={-1}
            onClick={(e) => {
              e.stopPropagation()
              jump(item.topic.id, item.hit.messageId)
            }}>
            <ArrowRight size={16} />
          </IconButton>
        </>
      )
    case 'expand':
      return (
        <>
          {item.label}
          <ChevronDown size={16} />
        </>
      )
    case 'messages':
      return (
        <>
          去消息查看更多
          <ArrowRight size={16} />
        </>
      )
    case 'page':
      return <>查看更多 {item.count} 条</>
  }
}

export function GlobalSearch({ library, onOpen, onAssistant, onClose }: Props) {
  const dialog = useRef<HTMLDialogElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const listId = useId()
  const [raw, setRaw] = useState('')
  const query = raw.trim()
  const [composing, setComposing] = useState(false)
  const confirmed = useRef(false)
  const [result, setResult] = useState<{ query: string; hits: SearchHit[]; error?: string }>()
  const [scope, setScope] = useState<Scope>('all')
  const [filter, setFilter] = useState<Filter>('all')
  const [source, setSource] = useState(false)
  const [time, setTime] = useState<keyof typeof times>('any')
  const since = useMemo(() => startTime(time), [time])
  const [expanded, setExpanded] = useState(new Set<string>())
  const [limit, setLimit] = useState(50)
  const [selectedId, setSelectedId] = useState<string>()
  const [preview, setPreview] = useState<Extract<Row, { kind: 'message' }>>()

  useLayoutEffect(() => {
    const element = dialog.current!
    element.showModal()
    input.current?.focus()
    return () => element.close()
  }, [])

  useEffect(() => {
    if (!query || composing) return
    let current = true
    const timer = window.setTimeout(
      () => {
        invoke<SearchHit[]>('library_search', { query }).then(
          (hits) => {
            if (current) setResult({ query, hits })
          },
          (error) => {
            if (current) setResult({ query, hits: [], error: String(error) })
          }
        )
      },
      confirmed.current ? 0 : 200
    )
    confirmed.current = false
    return () => {
      current = false
      window.clearTimeout(timer)
    }
  }, [query, composing])

  const pending = !!query && (result?.query !== query || composing)
  const error = !pending && query && result?.error
  const rows = useMemo(
    () =>
      pending || error
        ? []
        : searchRows({
            library,
            query,
            hits: result?.hits ?? [],
            scope,
            filter,
            since,
            expanded,
            limit
          }),
    [library, pending, error, query, result, scope, filter, since, expanded, limit]
  )
  const active = rows.find((item) => item.id === selectedId) ?? rows[0]
  const optionId = (row: Row) => listId + '-' + row.id
  const hasList = !preview && rows.length > 0

  useLayoutEffect(() => {
    if (hasList && selectedId) {
      document.getElementById(listId + '-' + selectedId)?.scrollIntoView?.({ block: 'nearest' })
    }
  }, [hasList, selectedId, listId])

  function reset() {
    setPreview(undefined)
    setSelectedId(undefined)
    setExpanded(new Set())
    setLimit(50)
  }

  function change(value: string) {
    reset()
    setRaw(value.trimStart())
    if (query !== value.trim()) setResult(undefined)
    if (!value.trim()) setScope('all')
  }

  function jump(topicId: string, messageId?: string) {
    onOpen(topicId, messageId)
    onClose()
  }

  function choose(row: Row) {
    switch (row.kind) {
      case 'topic':
        return jump(row.topic.id)
      case 'assistant':
        input.current?.focus()
        return onAssistant(row.assistant.id)
      case 'message':
        setSelectedId(row.id)
        if (scope === 'all') {
          setExpanded(new Set(expanded).add(row.topic.id))
          setSource(false)
        }
        setPreview(row)
        setScope('messages')
        break
      case 'expand':
        setExpanded(new Set(expanded).add(row.id))
        break
      case 'messages':
        reset()
        setScope('messages')
        setSource(false)
        break
      case 'page':
        setLimit(limit + 50)
        break
    }
    input.current?.focus()
  }

  function navigate(e: KeyboardEvent<HTMLInputElement>) {
    if (composing || e.nativeEvent.isComposing || e.keyCode === 229) return
    if (!active || e.currentTarget.value.trim() !== query) return
    if (e.key === 'Enter') {
      e.preventDefault()
      choose(active)
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      const next = (rows.indexOf(active) + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length
      setSelectedId(rows[next].id)
    }
  }

  return createPortal(
    <dialog
      ref={dialog}
      className="rs-search"
      data-ui="app.search"
      data-slot="dialog-content"
      aria-label="打开全局搜索"
      onCancel={(e) => {
        e.preventDefault()
        if (!composing) onClose()
      }}
      onKeyDown={(e) => {
        if (e.key !== 'Escape' || composing || e.nativeEvent.isComposing || e.keyCode === 229) return
        e.preventDefault()
        e.stopPropagation()
        onClose()
      }}
      onClick={(e) => {
        if (e.target === dialog.current) onClose()
      }}>
      <div className="search-body">
        <header>
          <div className="search-input">
            <Search size={20} />
            <input
              ref={input}
              value={raw}
              onChange={(e) => change(e.target.value)}
              onKeyDown={navigate}
              onCompositionStart={() => setComposing(true)}
              onCompositionEnd={(e) => {
                confirmed.current = true
                setComposing(false)
                change(e.currentTarget.value)
              }}
              spellCheck={false}
              placeholder="搜索对话、助手和消息..."
              aria-label="搜索所有话题和消息"
              role="combobox"
              aria-expanded={hasList}
              aria-controls={hasList ? listId : undefined}
              aria-activedescendant={hasList ? optionId(active) : undefined}
            />
            {raw ? (
              <IconButton
                label="清空搜索"
                size="sm"
                onClick={() => {
                  change('')
                  input.current?.focus()
                }}>
                <X size={16} />
              </IconButton>
            ) : (
              <IconButton label="关闭全局搜索" size="sm" onClick={onClose}>
                <X size={16} />
              </IconButton>
            )}
          </div>
          {query && (
            <div className="search-filters">
              <SegmentedControl
                label="搜索类型"
                options={scopes}
                value={scope}
                onChange={(value) => {
                  reset()
                  setScope(value)
                }}
              />
              {scope === 'messages' ? (
                <Button
                  size="sm"
                  variant="ghost"
                  aria-pressed={source}
                  onClick={() => {
                    reset()
                    setSource(!source)
                  }}>
                  对话消息
                </Button>
              ) : (
                <div className="mac-glass-selection rs-segments search-categories">
                  {categories.map(({ label, value }) => (
                    <Button
                      key={value}
                      data-glass-choice={value}
                      aria-pressed={filter === value}
                      variant="ghost"
                      size="sm"
                      onClick={() => {
                        reset()
                        setFilter(filter === value ? 'all' : value)
                      }}>
                      {label}
                    </Button>
                  ))}
                </div>
              )}
              <label className="search-time">
                <Clock3 size={14} />
                {times[time]}
                <ChevronDown size={14} />
                <select
                  aria-label={scope === 'messages' ? '创建时间' : '更新时间'}
                  value={time}
                  onChange={(e) => {
                    reset()
                    setTime(e.target.value as keyof typeof times)
                  }}>
                  {Object.entries(times).map(([key, text]) => (
                    <option key={key} value={key}>
                      {text}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          )}
        </header>
        {preview ? (
          <SearchPreview
            key={preview.hit.messageId}
            topic={preview.topic}
            messageId={preview.hit.messageId}
            query={query}
            onOpen={(id) => jump(preview.topic.id, id)}
            onClose={() => {
              setPreview(undefined)
              input.current?.focus()
            }}
          />
        ) : !hasList ? (
          <div role={error ? 'alert' : 'status'} className="search-status">
            {error ? '搜索失败　' + error : pending ? '加载中...' : query ? '无结果' : hint}
          </div>
        ) : (
          <div id={listId} role="listbox" className="search-list" data-scope={query && scope}>
            {rows.map((item) => (
              <Fragment key={item.id}>
                {item.heading && <div className="search-heading">{item.heading}</div>}
                {item.kind === 'message' && item.count && (
                  <div className="search-parent">
                    <span className="search-icon">
                      <MessageSquare size={14} />
                    </span>
                    <strong>{item.topic.title}</strong>
                    {item.topic.archived && <small>已归档</small>}
                    <small>对话消息 · {item.count}</small>
                  </div>
                )}
                <div
                  role="option"
                  id={optionId(item)}
                  aria-selected={active === item}
                  className={'search-row search-' + item.kind}
                  onMouseEnter={() => setSelectedId(item.id)}
                  onClick={() => choose(item)}>
                  <RowContent item={item} query={query} jump={jump} />
                </div>
              </Fragment>
            ))}
            {!query && rows.length < 3 && <div className="search-hint">{hint}</div>}
          </div>
        )}
        {query && (
          <footer>
            <span>
              <kbd>↑↓</kbd>选择
            </span>
            <span>
              <kbd>
                <CornerDownLeft size={12} />
              </kbd>
              打开
            </span>
            <button type="button" aria-label="关闭全局搜索" onClick={onClose}>
              <kbd>ESC</kbd>关闭
            </button>
          </footer>
        )}
      </div>
    </dialog>,
    document.body
  )
}
