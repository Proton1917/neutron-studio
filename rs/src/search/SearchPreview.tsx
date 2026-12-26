import { invoke } from '@tauri-apps/api/core'
import { ExternalLink, MessageSquare, X } from 'lucide-react'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'

import { MessageParts } from '../messages/MessageParts'
import { Button, IconButton } from '../shell'
import type { Message, Topic } from '../types'

interface PreviewProps {
  topic: Topic
  messageId: string
  query: string
  onClose: () => void
  onOpen: (id: string) => void
}

// Use live ranges so highlighting never writes into React, KaTeX or code markup.
function highlight(list: HTMLElement, query: string, target: HTMLElement | null) {
  const marks = window.Highlight && CSS.highlights && new Highlight()
  const expression = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi')
  const walker = document.createTreeWalker(list, NodeFilter.SHOW_TEXT)
  let first: Range | undefined
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (!node.parentElement?.closest('.msg-parts') || node.parentElement.closest('button,.katex-mathml')) continue
    for (const match of node.nodeValue!.matchAll(expression)) {
      const range = new Range()
      range.setStart(node, match.index)
      range.setEnd(node, match.index + match[0].length)
      marks?.add(range)
      if (!first && target?.contains(node)) first = range
    }
  }
  if (marks) CSS.highlights.set('rs-search-hit', marks)
  return {
    first,
    clear: () => {
      if (marks) CSS.highlights.delete('rs-search-hit')
    }
  }
}

export function SearchPreview({ topic, messageId, query, onClose, onOpen }: PreviewProps) {
  const [messages, setMessages] = useState<Message[]>()
  const [error, setError] = useState('')
  const [count, setCount] = useState(50)
  const list = useRef<HTMLDivElement>(null)
  const match = useRef<HTMLDivElement>(null)
  const distance = useRef<number | null>(null)

  useEffect(() => {
    let current = true
    invoke<Message[]>('search_preview', { topicId: topic.id, messageId, single: false }).then(
      (items) => {
        if (!current) return
        const index = items.findIndex((item) => item.id === messageId)
        setMessages(items.slice(0, index + 1))
      },
      (reason) => {
        if (current) setError(String(reason))
      }
    )
    return () => {
      current = false
    }
  }, [topic.id, messageId])

  useLayoutEffect(() => {
    const element = list.current
    if (!element || !messages?.length) return
    const { first, clear } = highlight(element, query, match.current)
    if (distance.current != null) {
      element.scrollTop = element.scrollHeight - distance.current
      distance.current = null
    } else {
      const hit = first?.getBoundingClientRect?.()
      if (hit?.height) {
        element.scrollTop += hit.top - element.getBoundingClientRect().top + (hit.height - element.clientHeight) / 2
      } else match.current?.scrollIntoView?.({ block: 'center' })
    }
    return clear
  }, [messages, count, query])

  return (
    <aside className="search-preview" aria-label="消息预览">
      <header>
        <span className="search-icon">
          <MessageSquare size={16} />
        </span>
        <strong>
          {topic.title}
          <small>对话消息{topic.archived && ' · 已归档'}</small>
        </strong>
        <IconButton label="关闭预览" onClick={onClose}>
          <X size={16} />
        </IconButton>
      </header>
      <div
        ref={list}
        className="search-history"
        onScroll={(event) => {
          const el = event.currentTarget
          if (messages && count < messages.length && el.scrollTop < 200 && distance.current == null) {
            distance.current = el.scrollHeight - el.scrollTop
            setCount(count + 50)
          }
        }}>
        {!messages?.length && (
          <div className="search-status" role={error ? 'alert' : 'status'}>
            {error || (messages ? '无结果' : '加载中...')}
          </div>
        )}
        {messages?.slice(-count).map((message) => (
          <div
            key={message.id}
            role="button"
            tabIndex={0}
            data-current={message.id === messageId}
            ref={message.id === messageId ? match : undefined}
            onKeyDown={(event) => {
              if (event.target === event.currentTarget && (event.key === 'Enter' || event.key === ' ')) {
                event.preventDefault()
                onOpen(message.id)
              }
            }}
            onClick={(event) => {
              if (!(event.target as Element).closest('button,summary')) onOpen(message.id)
            }}>
            <small>{message.role === 'user' ? '用户' : '助手'}</small>
            <MessageParts message={message} runnable={false} />
          </div>
        ))}
      </div>
      <Button className="search-open" size="sm" onClick={() => onOpen(messageId)}>
        <ExternalLink size={14} />
        打开
      </Button>
    </aside>
  )
}
