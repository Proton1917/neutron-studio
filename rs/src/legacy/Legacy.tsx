import { invoke } from '@tauri-apps/api/core'
import {
  Check,
  Copy,
  CopyX,
  ChevronLeft,
  ChevronRight,
  ChevronsLeft,
  ChevronsRight,
  List,
  Paperclip,
  RefreshCw,
  Wrench
} from 'lucide-react'
import {
  type ComponentProps,
  type ReactNode,
  type SyntheticEvent,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState
} from 'react'
import { useTranslation } from 'react-i18next'

import type { PreviewSource } from '@cherrystudio/file-preview/core'
import { Preview, type PreviewResources } from '@cherrystudio/file-preview/react'
import { Button, Input } from '@cherrystudio/ui'
import ThinkingEffect from '@renderer/components/chat/messages/blocks/ThinkingEffect'
import { ProModeTag } from '@renderer/components/tags/Model/ProModeTag'
import { ipcApi } from '@renderer/ipc'
import { getReasoningDisplayText } from '@renderer/utils/message/reasoningSummary'
import type { ThinkingTokenCount } from '@shared/data/types/message'
import { isOpenAIProModelId } from '@shared/utils/openAIProMode'

import { decode } from '../../bridge/files/registry'
import { DOCX_MIME, readDocx } from '../composer/attachments'
import type { Attachment } from '../types'
import { ReadOnlyMarkdown } from './ReadOnlyMarkdown'

import './legacy.css'

type Snapshot<T> = { data: T; wal: boolean }
type Entry = {
  id: string
  name: string
  archived: boolean
  assistantId: string | null
  modelId: string | null
  modelName: string | null
}
type Catalog = { assistants: Entry[]; topics: Entry[]; wal: boolean }
export type ImportSelection = {
  title: string
  wal: boolean
  archived?: boolean
  branch?: number
  request: { topicId: string | null; assistantId: string | null; branchId: string | null }
}
type ImportProps = { onImport?: (selection: ImportSelection) => void }
type Part =
  | { kind: 'text'; text: string }
  | { kind: 'thinking'; text: string; summary: boolean; thinkingMs?: number }
  | { kind: 'attachment'; name: string; index: number }
  | { kind: 'note'; label: string; text: string }
  | {
      kind: 'tool'
      name: string
      id: string
      state: string
      server: string | null
      wire: string | null
      reason: string | null
      input: string | null
      output: string | null
      error: string | null
    }
type HistoryMessage = {
  id: string
  createdAt: number
  role: 'assistant' | 'user' | 'system'
  status: 'success' | 'pending' | 'error' | 'paused'
  author: string | null
  model: string | null
  modelId: string | null
  proMode?: boolean
  thinkingTokens?: ThinkingTokenCount
  group: number
  parts: Part[]
}
type Thread = {
  active: string | null
  selected: string | null
  branches: { id: string; createdAt: number }[]
  messages: HistoryMessage[]
  total: number
  pages: number
}

const toolStates: Record<string, string> = {
  'input-streaming': '参数未完整',
  'input-available': '已记录参数',
  'approval-requested': '等待审批',
  'approval-responded': '已审批',
  cancelled: '已取消',
  preliminary: '临时结果',
  'output-available': '完成',
  'output-denied': '已拒绝',
  'output-error': '出错'
}
const statuses = { success: '', pending: '未完成', paused: '已暂停', error: '出错' }
const walNotice = '旧版仍有写入日志，最新记录可能尚未显示。退出旧版后可刷新。'

function IconButton({ label, ...props }: Omit<ComponentProps<typeof Button>, 'size'> & { label: string }) {
  return <Button type="button" variant="ghost" size="icon-sm" title={label} aria-label={label} {...props} />
}

function Disclosure({
  label,
  tool = false,
  defaultOpen = false,
  children
}: {
  label: ReactNode
  tool?: boolean
  defaultOpen?: boolean
  children: ReactNode
}) {
  const id = useId()
  const [expanded, setExpanded] = useState(defaultOpen)
  return (
    <div className={tool ? 'msg-tool' : 'legacy-section'}>
      <button
        type="button"
        className={tool ? 'msg-tool-title' : 'legacy-section-title'}
        aria-expanded={expanded}
        aria-controls={id}
        onClick={() => setExpanded((value) => !value)}>
        {!tool && <ChevronRight size={14} />}
        {label}
        {tool && <ChevronRight size={14} />}
      </button>
      <div hidden={!expanded} id={id}>
        {children}
      </div>
    </div>
  )
}

function ToolCode({ code }: { code: string }) {
  const [copied, setCopied] = useState<boolean>()
  const Icon = copied === undefined ? Copy : copied ? Check : CopyX
  const label = copied === undefined ? '复制代码' : copied ? '已复制' : '复制失败，请手动复制'
  return (
    <div className="legacy-code">
      <IconButton
        label={label}
        onClick={async () => {
          try {
            await navigator.clipboard.writeText(code)
            setCopied(true)
          } catch {
            setCopied(false)
          }
        }}>
        <Icon size={14} />
      </IconButton>
      <Disclosure label="Python" defaultOpen>
        <pre>
          <code>{code}</code>
        </pre>
      </Disclosure>
    </div>
  )
}

function ToolInput({ input }: { input: string }) {
  // 只有单一 code 参数才拆出代码，保留含超时等额外字段的原始记录。
  if (input.startsWith('{"code":')) {
    try {
      const args = JSON.parse(input)
      if (typeof args.code === 'string' && Object.keys(args).length === 1) {
        return <ToolCode code={args.code} />
      }
    } catch {
      /* 旧版可以只保存了半段参数。 */
    }
  }
  return <pre>{input}</pre>
}

function ProReasoning({ part, message }: { part: Extract<Part, { kind: 'thinking' }>; message: HistoryMessage }) {
  const id = useId()
  const [expanded, setExpanded] = useState(false)
  const content =
    expanded && part.summary
      ? getReasoningDisplayText({
          type: 'reasoning',
          text: part.text,
          providerMetadata: { cherry: { reasoningKind: 'summary' } }
        })
      : part.text
  return (
    <div data-ui="part:message-reasoning" className="message-thought-container legacy-reasoning">
      <button type="button" aria-expanded={expanded} aria-controls={id} onClick={() => setExpanded((value) => !value)}>
        <ThinkingEffect
          preview=""
          expanded={expanded}
          streaming={false}
          previewActive={false}
          hasReasoning
          proMode
          status={message.status}
          durationMs={part.thinkingMs}
          thinkingTokens={message.thinkingTokens}
          animateThinkingTokens={false}
        />
      </button>
      {expanded && (
        <div id={id} className="neutron-disclosure-panel legacy-summary">
          <ReadOnlyMarkdown source={content} />
        </div>
      )}
    </div>
  )
}

const previewResources: PreviewResources = {
  async readPdfResource(kind, name) {
    return (await ipcApi.request('pdfjs.resource.read', { kind, name })).content
  }
}

function blockPreviewLink(event: SyntheticEvent) {
  if (event.target instanceof Element && event.target.closest('a[href]')) {
    event.preventDefault()
    event.stopPropagation()
  }
}

function AttachmentPreview({
  part,
  topicId,
  messageId
}: {
  part: Extract<Part, { kind: 'attachment' }>
  topicId: string
  messageId: string
}) {
  const { t, i18n } = useTranslation('rsLegacy')
  const id = useId()
  const [file, setFile] = useState<Attachment>()
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const open = loading || !!file || !!error
  const pdf = useMemo<PreviewSource | undefined>(() => {
    if (file?.mime !== 'application/pdf') return
    return {
      id,
      name: file.name,
      mediaType: file.mime,
      async open(signal) {
        signal?.throwIfAborted()
        const bytes = decode(file.data)
        return {
          revision: id,
          size: bytes.length,
          async readRange(offset, length, signal) {
            signal?.throwIfAborted()
            return bytes.subarray(offset, offset + length)
          },
          async close() {}
        }
      }
    }
  }, [file, id])

  async function toggle() {
    if (open) {
      setFile(undefined)
      setError('')
      return
    }
    setLoading(true)
    try {
      const original = await invoke<Attachment>('legacy_attachment', { topicId, messageId, index: part.index })
      setFile(
        original.mime === DOCX_MIME
          ? { name: original.name, mime: 'text/plain', data: await readDocx(original.data, true) }
          : original
      )
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason))
    } finally {
      setLoading(false)
    }
  }
  const fail = () => {
    setFile(undefined)
    setError(t('previewError'))
  }
  return (
    <div className="legacy-attachment">
      <Button
        type="button"
        variant="ghost"
        size="sm"
        aria-expanded={open}
        aria-controls={id}
        title={t(open ? 'collapseFile' : 'previewFile', { name: part.name })}
        disabled={loading}
        onClick={toggle}>
        <Paperclip size={14} />
        <span>{part.name}</span>
      </Button>
      <div id={id} hidden={!open}>
        {loading && <span role="status">{t('previewLoading')}</span>}
        {error && <span role="alert">{error}</span>}
        {file?.mime.startsWith('text/') && <pre>{file.data}</pre>}
        {file?.mime.startsWith('image/') && (
          <img alt={part.name} src={`data:${file.mime};base64,${file.data}`} onError={fail} />
        )}
        {pdf && (
          <div
            className="legacy-pdf"
            onClickCapture={blockPreviewLink}
            onAuxClickCapture={blockPreviewLink}
            onContextMenuCapture={blockPreviewLink}
            onDragStartCapture={blockPreviewLink}>
            <Preview source={pdf} resources={previewResources} locale={i18n.language} onError={fail} />
          </div>
        )}
      </div>
    </div>
  )
}

function Piece({ part, message, topicId }: { part: Part; message: HistoryMessage; topicId: string }) {
  switch (part.kind) {
    case 'text':
      return <ReadOnlyMarkdown source={part.text} />
    case 'thinking':
      if (message.proMode) return <ProReasoning part={part} message={message} />
      return (
        <Disclosure label="思考过程">
          <ReadOnlyMarkdown source={part.text} />
        </Disclosure>
      )
    case 'attachment':
      return <AttachmentPreview part={part} topicId={topicId} messageId={message.id} />
    case 'note':
      return (
        <div className="legacy-note">
          {part.label}
          {part.text && <pre>{part.text}</pre>}
        </div>
      )
    case 'tool':
      return (
        <Disclosure
          tool
          label={
            <>
              <Wrench size={14} />
              <strong>
                工具 · {part.server && `${part.server} · `}
                {part.name}
              </strong>
              <span>{Object.hasOwn(toolStates, part.state) ? toolStates[part.state] : part.state || '状态未知'}</span>
            </>
          }>
          <div className="msg-tool-body">
            {part.id && <div className="msg-small">调用 ID　{part.id}</div>}
            {part.wire && <div className="msg-small">调用名称　{part.wire}</div>}
            {part.reason && (
              <>
                审批说明<pre>{part.reason}</pre>
              </>
            )}
            {part.input !== null && (
              <>参数{part.name === 'python_execute' ? <ToolInput input={part.input} /> : <pre>{part.input}</pre>}</>
            )}
            {part.output !== null && (
              <>
                结果<pre>{part.output}</pre>
              </>
            )}
            {part.error && (
              <>
                错误<pre>{part.error}</pre>
              </>
            )}
          </div>
        </Disclosure>
      )
  }
}

function History({ topic, wal, onImport }: ImportProps & { topic: Entry; wal: boolean }) {
  const topicId = topic.id
  const { t } = useTranslation('rsLegacy')
  const history = useRef<HTMLElement>(null)
  const [branchId, selectBranch] = useState<string | null>(null)
  const [page, setPage] = useState(0)
  const [result, setResult] = useState<Snapshot<Thread> | null>(null)
  const [error, setError] = useState('')
  useEffect(() => {
    let current = true
    setResult(null)
    setError('')
    invoke<Snapshot<Thread>>('legacy_messages', { topicId, branchId, page }).then(
      (value) => {
        if (!current) return
        for (const message of value.data.messages) {
          if (message.role !== 'assistant' || !message.modelId) continue
          const native = isOpenAIProModelId(message.modelId.split('::').at(-1)!)
          message.proMode ??= native
          if (native && message.proMode && message.model) message.model = message.model.replace(/[\s_-]+Pro$/i, '')
        }
        setResult(value)
      },
      (reason) => {
        if (current) setError(String(reason))
      }
    )
    return () => {
      current = false
    }
  }, [topicId, branchId, page])
  useLayoutEffect(() => {
    const pane = history.current
    if (pane && result && page === 0 && result.data.pages > 1) pane.scrollTop = pane.scrollHeight
  }, [result, page])
  if (error) return <p role="alert">{error}</p>
  if (!result) return <p role="status">正在读取旧消息…</p>
  const { branches, messages, active, selected, total, pages } = result.data
  const index = branches.findIndex((b) => b.id === selected)
  const changeBranch = (id: string) => {
    if (selected === id) return
    setResult(null)
    selectBranch(id)
    setPage(0)
  }
  const goToPage = (next: number) => {
    selectBranch(selected)
    setPage(next)
  }
  return (
    <>
      {!wal && result.wal && <p role="status">{walNotice}</p>}
      <div className="legacy-nav">
        {branches.length > 1 && (
          <nav className="legacy-branches" aria-label="分支">
            <IconButton label="上一分支" disabled={index <= 0} onClick={() => changeBranch(branches[index - 1].id)}>
              <ChevronLeft size={14} />
            </IconButton>
            <select aria-label="历史分支" value={selected ?? ''} onChange={(e) => changeBranch(e.target.value)}>
              {branches.map((branch, i) => (
                <option value={branch.id} key={branch.id}>
                  分支 {i + 1}
                  {active === branch.id ? '（旧版选中）' : ''} · {new Date(branch.createdAt).toLocaleString()}
                </option>
              ))}
            </select>
            <IconButton
              label="下一分支"
              disabled={index + 1 >= branches.length}
              onClick={() => changeBranch(branches[index + 1].id)}>
              <ChevronRight size={14} />
            </IconButton>
          </nav>
        )}
        <span>{total ? `共 ${total} 条消息` : '这个话题还没有消息'}</span>
        {pages > 1 && (
          <div className="legacy-pages">
            {pages > 2 && (
              <IconButton label="最早一页" disabled={page + 1 >= pages} onClick={() => goToPage(pages - 1)}>
                <ChevronsLeft size={15} />
              </IconButton>
            )}
            <Button variant="secondary" size="sm" disabled={page + 1 >= pages} onClick={() => goToPage(page + 1)}>
              更早
            </Button>
            <span>
              {pages - page} / {pages}
            </span>
            <Button variant="secondary" size="sm" disabled={!page} onClick={() => goToPage(page - 1)}>
              更晚
            </Button>
            {pages > 2 && (
              <IconButton label="最新一页" disabled={!page} onClick={() => goToPage(0)}>
                <ChevronsRight size={15} />
              </IconButton>
            )}
          </div>
        )}
      </div>
      <section ref={history} className="legacy-history" aria-label="旧版消息" tabIndex={0}>
        {messages.map((m) => (
          <article
            key={m.id}
            className="msg-row"
            data-role={m.role}
            aria-label={m.role === 'user' ? '你' : m.role === 'system' ? '系统' : m.author || '助手'}>
            {m.role !== 'user' && (
              <header className="msg-line">
                <span className="message-identity-pill message-assistant-pill">
                  <strong>{m.role === 'system' ? '系统' : m.author || '助手'}</strong>
                  {m.model && <span title={m.model}>{m.model}</span>}
                  {m.proMode && (
                    <span data-message-pro-badge>
                      <ProModeTag size={9} />
                    </span>
                  )}
                </span>
                {m.group > 0 && <span>回答组 {m.group}</span>}
                <time>{new Date(m.createdAt).toLocaleString()}</time>
              </header>
            )}
            <div className="msg-parts">
              {m.parts.length ? (
                m.parts.map((part, i) => <Piece key={i} part={part} message={m} topicId={topicId} />)
              ) : (
                <p>无可显示的内容</p>
              )}
            </div>
            {m.role === 'user' && (
              <footer className="msg-line msg-actions">
                <time>{new Date(m.createdAt).toLocaleString()}</time>
              </footer>
            )}
            {m.status !== 'success' && (
              <div className="msg-status" data-status={m.status}>
                {Object.hasOwn(statuses, m.status) ? statuses[m.status] : m.status}
              </div>
            )}
          </article>
        ))}
      </section>
      {onImport && (
        <div className="legacy-actions">
          <Button
            onClick={() =>
              onImport({
                title: t('topicTitle', { name: entryLabel(topic) }),
                wal: wal || result.wal,
                archived: topic.archived,
                branch: branches.length > 1 ? index + 1 : undefined,
                request: { topicId, assistantId: null, branchId: selected ?? null }
              })
            }>
            {t('continue')}
          </Button>
        </div>
      )}
    </>
  )
}

function entryLabel(entry: Entry) {
  return (entry.archived ? '已归档 · ' : '') + (entry.name || '未命名话题')
}

export function Legacy({ onImport }: ImportProps) {
  const { t } = useTranslation('rsLegacy')
  const [generation, refresh] = useState(0)
  const [catalog, setCatalog] = useState<Catalog | null>(null)
  const [error, setError] = useState('')
  const [assistant, setAssistant] = useState('')
  const [topic, setTopic] = useState('')
  const [query, setQuery] = useState('')
  useEffect(() => {
    let current = true
    setCatalog(null)
    setError('')
    Promise.all([invoke<Snapshot<Entry[]>>('legacy_assistants'), invoke<Snapshot<Entry[]>>('legacy_topics')]).then(
      ([a, t]) => {
        if (current) setCatalog({ assistants: a.data, topics: t.data, wal: a.wal || t.wal })
      },
      (reason) => {
        if (current) setError(String(reason))
      }
    )
    return () => {
      current = false
    }
  }, [generation])
  const owner = catalog?.assistants.find((a) => a.id === assistant)
  const filter = query.trim().toLocaleLowerCase()
  const topics =
    catalog?.topics.filter(
      (t) => (!owner || t.assistantId === owner.id) && t.name.toLocaleLowerCase().includes(filter)
    ) ?? []
  const selected = topics.find((t) => t.id === topic)
  const author = owner ?? catalog?.assistants.find((a) => a.id === selected?.assistantId)
  const model = selected?.modelId ? selected : author
  const chooseAssistant = (id: string) => {
    setAssistant(id)
    setTopic('')
  }
  return (
    <div className="legacy">
      <div className="legacy-nav">
        {catalog && (
          <>
            {selected && (
              <IconButton label="返回话题列表" onClick={() => setTopic('')}>
                <List size={16} />
              </IconButton>
            )}
            <select aria-label="旧版助手" value={owner?.id ?? ''} onChange={(e) => chooseAssistant(e.target.value)}>
              <option value="">全部助手</option>
              {catalog.assistants.map((a) => (
                <option key={a.id} value={a.id}>
                  {entryLabel(a)}
                </option>
              ))}
            </select>
            <Input
              aria-label="筛选旧话题"
              type="search"
              placeholder="筛选话题"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value)
                setTopic('')
              }}
            />
            <select
              className="legacy-topic"
              aria-label="旧版话题"
              value={selected?.id ?? ''}
              onChange={(e) => setTopic(e.target.value)}>
              <option value="">{topics.length ? `选择话题（${topics.length}）` : '没有匹配的话题'}</option>
              {topics.map((t) => (
                <option key={t.id} value={t.id}>
                  {entryLabel(t)}
                </option>
              ))}
            </select>
          </>
        )}
        <IconButton label="刷新旧资料" onClick={() => refresh(generation + 1)}>
          <RefreshCw size={15} />
        </IconButton>
      </div>
      {error ? <p role="alert">{error}</p> : !catalog && <p role="status">正在读取旧资料…</p>}
      {catalog?.wal && <p role="status">{walNotice}</p>}
      {(author || model?.modelId) && (
        <div className="legacy-note">
          {author?.name}
          {model?.modelId && (
            <span>
              　{selected?.modelId ? '话题模型' : '助手模型'}　
              {model.modelName && model.modelName !== model.modelId
                ? `${model.modelName}（${model.modelId}）`
                : model.modelId}
            </span>
          )}
        </div>
      )}
      {catalog && selected && <History key={selected.id} topic={selected} wal={catalog.wal} onImport={onImport} />}
      {catalog && !selected && (
        <>
          <div className="legacy-catalog">
            <nav aria-label="助手列表">
              <button
                type="button"
                className="mac-resource-row"
                aria-pressed={!owner}
                data-selected={!owner}
                onClick={() => chooseAssistant('')}>
                全部助手
              </button>
              {catalog.assistants.map((a) => (
                <button
                  type="button"
                  className="mac-resource-row"
                  key={a.id}
                  aria-pressed={owner === a}
                  data-selected={owner === a}
                  onClick={() => chooseAssistant(a.id)}>
                  {entryLabel(a)}
                </button>
              ))}
            </nav>
            <nav aria-label="话题列表">
              {topics.map((t) => (
                <button type="button" className="mac-resource-row" key={t.id} onClick={() => setTopic(t.id)}>
                  {entryLabel(t)}
                </button>
              ))}
              {!topics.length && <p className="legacy-note">{filter ? '没有匹配的话题' : '暂无话题'}</p>}
            </nav>
          </div>
          <div className="legacy-actions">
            <p className="legacy-note">{t('browse')}</p>
            {onImport && (
              <>
                {owner && (
                  <Button
                    variant="outline"
                    onClick={() =>
                      onImport({
                        title: t('assistantTitle', {
                          name: owner.name,
                          total: catalog.topics.filter((item) => item.assistantId === owner.id).length
                        }),
                        wal: catalog.wal,
                        request: { assistantId: owner.id, topicId: null, branchId: null }
                      })
                    }>
                    {t('assistant')}
                  </Button>
                )}
                <Button
                  disabled={!catalog.assistants.length && !catalog.topics.length}
                  onClick={() =>
                    onImport({
                      title: t('allTitle', { total: catalog.topics.length }),
                      wal: catalog.wal,
                      request: { assistantId: null, topicId: null, branchId: null }
                    })
                  }>
                  {t('all')}
                </Button>
              </>
            )}
          </div>
        </>
      )}
    </div>
  )
}
