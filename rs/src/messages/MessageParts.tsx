import { invoke } from '@tauri-apps/api/core'
import { ChevronRight, FileText, GitFork, Wrench } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

import '../../../src/renderer/components/chat/messages/blocks/ThinkingEffect.css'
import { getReasoningLines } from '../../../src/renderer/utils/message/reasoningLines'
import { Button } from '../shell'
import { type Attachment, type Message, type Segment, type ToolStatus, type Usage } from '../types'
import { CopyButton } from './CopyButton'
import { CodeBlock, Markdown } from './Markdown'

function Thinking({ text, live, tokens }: { text: string; live: boolean; tokens?: number }) {
  const [open, setOpen] = useState(false)
  const id = useId()
  const lines = live && !open ? getReasoningLines(text).slice(-3) : []
  const label = live ? '正在思考' : '思考过程'
  return (
    <div className="msg-thought" data-ui="part:message-reasoning">
      <button
        type="button"
        className="msg-thought-toggle"
        aria-label={label}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => setOpen(!open)}>
        <span
          className="thinking-effect"
          data-expanded={open}
          style={{ height: lines.length ? Math.min(75, (lines.length + 1) * 14 + 25) : 38 }}>
          <span className="thinking-bulb" data-streaming={live}>
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
              <g transform="translate(8,8)">
                <ellipse
                  rx="6.2"
                  ry="2.6"
                  transform="rotate(-32)"
                  stroke="currentColor"
                  strokeWidth="1.2"
                  opacity="0.88"
                />
                <ellipse
                  rx="6.2"
                  ry="2.6"
                  transform="rotate(58)"
                  stroke="currentColor"
                  strokeWidth="1.1"
                  opacity="0.58"
                />
                <circle r="1.85" fill="currentColor" />
              </g>
            </svg>
          </span>
          <span className="thinking-lines">
            <span className="thinking-title">
              {label}
              {tokens ? ' (' + tokens.toLocaleString() + ' tokens)' : null}
            </span>
            {lines.length > 0 && (
              <span className="thinking-preview" aria-hidden="true">
                {lines.map((line, i) => (
                  <span key={i}>{line}</span>
                ))}
              </span>
            )}
          </span>
          <ChevronRight size={18} strokeWidth={1.5} className="thinking-arrow" />
        </span>
      </button>
      {open && (
        <div className="msg-thought-content" id={id}>
          <CopyButton text={text} label="复制思考过程" />
          <Markdown source={text} />
        </div>
      )}
    </div>
  )
}

const toolLabels: Record<ToolStatus, string> = {
  pending: '等待执行',
  running: '正在执行',
  success: '执行完成',
  failed: '执行失败',
  rejected: '已拒绝',
  cancelled: '已取消',
  uncertain: '执行结果未知，请先核实'
}

type ToolSegment = Extract<Segment, { kind: 'tool' }>

type McpServer = {
  config: { name: string }
  tools: { alias: string; name: string; description?: string }[]
}

function useApprovalInfo(alias?: string) {
  const [info, setInfo] = useState<{ alias: string; title?: string; description: string }>()
  useEffect(() => {
    if (!alias?.startsWith('mcp_')) return
    let active = true
    const unknown = { alias, description: '无法确认工具来源，请核对 MCP 服务设置。' }
    // Read only the saved catalog. A new discovery has different aliases and can launch a process.
    invoke<McpServer[]>('mcp_servers').then(
      (servers) => {
        if (!active) return
        const matches = servers.flatMap(({ config, tools }) =>
          tools.filter((tool) => tool.alias === alias).map((tool) => ({ service: config.name, tool }))
        )
        const match = matches.length === 1 ? matches[0] : undefined
        setInfo(
          match?.service && match.tool.name
            ? {
                alias,
                title: match.service + ' / ' + match.tool.name,
                description: match.tool.description?.trim() || '服务未提供工具说明。'
              }
            : unknown
        )
      },
      () => {
        if (active) setInfo(unknown)
      }
    )
    return () => {
      active = false
    }
  }, [alias])
  if (alias === 'python_execute') {
    return {
      title: '本地 Python / python_execute',
      description: '在本机 Pyodide 沙盒中运行下方代码，并将结果返回给模型。'
    }
  }
  return info?.alias === alias ? info : undefined
}

function ToolArguments({ call }: { call: ToolSegment['call'] }) {
  const args = call.arguments
  if (
    call.name === 'python_execute' &&
    args &&
    typeof args === 'object' &&
    'code' in args &&
    typeof args.code === 'string'
  ) {
    const { code, ...options } = args as { code: string; [key: string]: unknown }
    return (
      <>
        {Object.keys(options).length === 1 && typeof options.timeout === 'number' ? (
          <div className="msg-small">
            执行时限　{options.timeout / 1000} 秒（{options.timeout} 毫秒）
          </div>
        ) : (
          Object.keys(options).length > 0 && <CodeBlock language="json" code={JSON.stringify(options, null, 2)} />
        )}
        <CodeBlock language="python" code={code} />
      </>
    )
  }
  return <CodeBlock language="json" code={typeof args === 'string' ? args : JSON.stringify(args, null, 2)} />
}

function ToolPart({ part, decide }: { part: ToolSegment; decide?: (approved: boolean) => void }) {
  const [expanded, setExpanded] = useState(false)
  const { status, call, result, image, progress } = part
  const open = expanded || Boolean(decide)
  const label = decide ? '等待批准' : toolLabels[status]
  const info = useApprovalInfo(decide ? call.name : undefined)
  return (
    <section className="msg-tool" data-status={status}>
      <button
        type="button"
        className="msg-tool-title"
        onClick={() => setExpanded(!expanded)}
        aria-expanded={open}
        disabled={Boolean(decide)}>
        <Wrench size={14} />
        <strong>{info?.title || call.name || '工具'}</strong>
        <span>{label}</span>
        {!decide && <ChevronRight size={14} className="msg-chevron" />}
      </button>
      {progress && <div className="msg-notice">{progress}</div>}
      {open && (
        <div className="msg-tool-body">
          {info && <div className="msg-tool-description">{info.description}</div>}
          <div className="msg-small">
            调用 ID　{call.id}
            {part.approved === true && ' · 已批准'}
          </div>
          {info?.title && call.name.startsWith('mcp_') && <div className="msg-small">工具别名　{call.name}</div>}
          <ToolArguments call={call} />
          {result != null && (
            <div>
              <div className="msg-line">
                <span className="msg-small">执行结果</span>
                <CopyButton text={result} label="复制执行结果" />
              </div>
              <pre tabIndex={0}>{result}</pre>
            </div>
          )}
          {image && /^data:image\/(?:png|jpeg|webp|gif);base64,/i.test(image) && (
            <img src={image} alt={call.name + ' 输出图片'} />
          )}
          {decide && (
            <div className="msg-line msg-decisions">
              <Button size="sm" onClick={() => decide(false)}>
                拒绝
              </Button>
              <Button size="sm" variant="primary" onClick={() => decide(true)}>
                批准执行
              </Button>
            </div>
          )}
        </div>
      )}
    </section>
  )
}

type PreviewProps = { file: Attachment; messageId: string; index: number }

function ImagePreview({ file, messageId, index }: PreviewProps) {
  const ref = useRef<HTMLSpanElement>(null)
  const [data, setData] = useState(file.data)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    if (data || failed) return
    let active = true
    const observer = new IntersectionObserver((entries) => {
      if (!active || !entries.some((entry) => entry.isIntersecting)) return
      observer.disconnect()
      invoke<string>('image', { messageId, index }).then(
        (bytes) => {
          if (active) setData(bytes)
        },
        () => {
          if (active) setFailed(true)
        }
      )
    })
    observer.observe(ref.current!)
    return () => {
      active = false
      observer.disconnect()
    }
  }, [messageId, index, data, failed])

  if (failed) return <div className="msg-error">无法加载图片　{file.name}</div>
  return data ? (
    <img
      className="msg-attachment"
      src={'data:' + file.mime + ';base64,' + data}
      alt={file.name}
      onError={() => setFailed(true)}
    />
  ) : (
    <span ref={ref} className="msg-file">
      {file.name}
    </span>
  )
}

function FilePreview({ file, messageId, index }: PreviewProps) {
  if (/^image\/(?:png|jpeg|webp|gif)$/i.test(file.mime)) {
    return <ImagePreview file={file} messageId={messageId} index={index} />
  }
  return (
    <div className="msg-file">
      <FileText size={14} />
      {file.name}
    </div>
  )
}

// Only adjacent chunks share a Markdown document. Never join text across a tool result.
export function coalesce(segments: Segment[]) {
  const result: Segment[] = []
  for (const part of segments) {
    const last = result.at(-1)
    if ((part.kind === 'text' || part.kind === 'thinking') && last?.kind === part.kind) {
      result[result.length - 1] = { kind: part.kind, text: last.text + part.text }
    } else {
      result.push(part)
    }
  }
  return result
}

export function MessageParts({
  message,
  approve,
  runnable
}: {
  message: Message
  approve?: (id: string, callId: string, approved: boolean) => void
  runnable: boolean
}) {
  const parts = coalesce(message.segments)
  const thoughtTokens = parts.filter((p) => p.kind === 'thinking').length === 1 ? message.usage.reasoning : undefined
  const pending =
    message.status === 'approval'
      ? parts.find((p) => p.kind === 'tool' && p.status === 'pending' && p.approved == null)
      : undefined
  return (
    <div className="msg-parts">
      {message.attachments.map((file, i) => (
        <FilePreview key={i} file={file} messageId={message.id} index={i} />
      ))}
      {message.pro != null && <Routes pro={message.pro as Pro} interrupted={message.status === 'interrupted'} />}
      {parts.map((part, i) => {
        switch (part.kind) {
          case 'text':
            return <Markdown key={i} source={part.text} runnable={runnable} />
          case 'thinking': {
            const live = i === parts.length - 1 && message.status === 'streaming'
            return <Thinking key={i + '-' + live} text={part.text} live={live} tokens={thoughtTokens} />
          }
          case 'tool':
            return (
              <ToolPart
                key={i + '-' + part.call.id}
                part={part}
                decide={approve && part === pending ? (yes) => approve(message.id, part.call.id, yes) : undefined}
              />
            )
          case 'notice':
            return (
              <div key={i} className="msg-notice">
                {part.text}
              </div>
            )
        }
      })}
    </div>
  )
}

function usageText(usage: Usage) {
  const { input, output, reasoning, cached, cost } = usage
  return [
    '输入 ' + input.toLocaleString(),
    '输出 ' + output.toLocaleString(),
    reasoning ? '思考 ' + reasoning.toLocaleString() : null,
    cached ? '缓存 ' + cached.toLocaleString() : null,
    cost == null ? null : '$' + cost
  ]
    .filter(Boolean)
    .join(' · ')
}

export function MessageUsage({ message }: { message: Message }) {
  const { usage, roundUsage, model } = message
  const [preview, setPreview] = useState<DOMRect>()
  if (!roundUsage.length && !usage.input && !usage.output && !usage.reasoning && !usage.cached && usage.cost == null)
    return null
  return (
    <details className="msg-usage">
      <summary
        aria-label="Token 用量"
        onClick={() => setPreview(undefined)}
        onMouseEnter={(event) => {
          if (!event.currentTarget.closest('details[open]')) setPreview(event.currentTarget.getBoundingClientRect())
        }}
        onMouseLeave={() => setPreview(undefined)}>
        {(usage.input + usage.output).toLocaleString()} Tokens
        {preview &&
          createPortal(
            <span
              className="msg-usage-preview"
              aria-hidden="true"
              style={{
                left: Math.max(16, Math.min(window.innerWidth - 16, preview.right) - 448),
                ...(preview.top >= window.innerHeight / 2
                  ? { bottom: window.innerHeight - preview.top + 8 }
                  : { top: preview.bottom + 8 })
              }}>
              {model && <strong>{model.name || model.model}</strong>}
              <span className="msg-usage-counts">
                <span>
                  输入<b>{usage.input.toLocaleString()} Tokens</b>
                </span>
                <span>
                  输出<b>{usage.output.toLocaleString()} Tokens</b>
                </span>
              </span>
              <span className="msg-line">
                <span>思考 {usage.reasoning.toLocaleString()} Tokens</span>
                <span>缓存读取 {usage.cached.toLocaleString()} Tokens</span>
                {usage.cost != null && <span>${usage.cost}</span>}
              </span>
            </span>,
            document.body
          )}
      </summary>
      <div>合计　{usageText(usage)}</div>
      {roundUsage.map((round, i) => (
        <div key={i}>
          第 {i + 1} 轮　{usageText(round)}
        </div>
      ))}
    </details>
  )
}

const routeLabels = { running: '推理中', failed: '失败', waiting: '等待中', done: '完成', stopped: '已停止' }

interface Pro {
  routes?: {
    id: string
    step: number
    status: keyof typeof routeLabels
    answer?: string
    evidence?: string
    error?: string
    usage: Usage
  }[]
  summaryUsage?: Usage
  synthesisUsage?: Usage
}

function Routes({ pro, interrupted }: { pro: Pro; interrupted: boolean }) {
  const [open, setOpen] = useState(false)
  if (!pro.routes?.length) return null
  return (
    <div className="msg-routes">
      <Button variant="ghost" size="sm" aria-expanded={open} onClick={() => setOpen(!open)}>
        <GitFork size={14} />
        协同推理 · {pro.routes.length} 条路径
        <ChevronRight className="msg-chevron" size={14} />
      </Button>
      {open && (
        <div className="msg-inset">
          {pro.routes.map((route) => (
            <details key={route.id}>
              <summary>
                {route.id} · 第 {route.step} 步 ·{' '}
                {interrupted && (route.status === 'running' || route.status === 'waiting')
                  ? '已中断'
                  : routeLabels[route.status]}
              </summary>
              <div className="msg-small">{usageText(route.usage)}</div>
              {route.error && <div className="msg-error">{route.error}</div>}
              {route.evidence && <Markdown source={route.evidence} />}
              {route.answer && <Markdown source={route.answer} />}
            </details>
          ))}
          {pro.summaryUsage && <div className="msg-small">阶段总结　{usageText(pro.summaryUsage)}</div>}
          {pro.synthesisUsage && <div className="msg-small">最终汇总　{usageText(pro.synthesisUsage)}</div>}
        </div>
      )}
    </div>
  )
}
