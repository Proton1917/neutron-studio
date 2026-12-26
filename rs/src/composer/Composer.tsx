import { invoke } from '@tauri-apps/api/core'
import { ArrowUp, CirclePause, FileText, MessageSquarePlus, Plus, X } from 'lucide-react'
import { type Ref, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from 'react'

import { Button, Dialog, IconButton } from '../shell'
import type { Attachment, ModelConfig } from '../types'
import { ACCEPT, attachmentWarning, extractPdfText, MAX_BYTES, type PreparedFile, readAttachment } from './attachments'
import { McpLogo } from './McpLogo'
import { ModelPicker, ResponseSettings, resolveSelection, type Selection } from './ModelPicker'
import { useImeEnter } from './useImeEnter'

import './composer.css'

export interface ComposerHandle {
  focus(): void
  getSelection(): { selected: ModelConfig[]; warning: string; pro: boolean }
}

export interface ComposerProps {
  ref?: Ref<ComposerHandle>
  topicId: string | null
  models: ModelConfig[]
  defaultModelId: string
  busy: boolean
  disabled?: boolean
  onSend: (text: string, attachments: Attachment[], models: ModelConfig[], pro: boolean) => Promise<void>
  onStop: () => void
  onSettings: () => void
  onMcp?: () => void
  onNewTopic?: () => void
}

interface Item extends Partial<PreparedFile> {
  id: number
  file: File
  pending: boolean
  error?: string
}

interface Draft {
  text: string
  items: Item[]
  selection?: Selection
  fileError?: string
  sendError?: string
  sending?: boolean
}

const empty: Draft = { text: '', items: [] }

function DraftTokens({ text }: { text: string }) {
  const [result, setResult] = useState<{ text: string; count: number }>()
  useEffect(() => {
    setResult(undefined)
    if (!text) return
    let current = true
    const timer = window.setTimeout(() => {
      void invoke<number>('token_count', { text }).then(
        (count) => {
          if (current) setResult({ text, count })
        },
        () => {
          if (current) setResult(undefined)
        }
      )
    }, 240)
    return () => {
      current = false
      window.clearTimeout(timer)
    }
  }, [text])
  if (!text || result?.text !== text) return null
  return (
    <small className="rs-token-estimate" title="按 o200k_base 估算本条文字，不含附件与历史记录">
      {result.count.toLocaleString()} {result.count === 1 ? 'Token' : 'Tokens'}
    </small>
  )
}

function focusMessage(field: HTMLTextAreaElement | null) {
  if (
    !field ||
    field.readOnly ||
    field.closest('[inert]') ||
    document.querySelector('dialog[open], .library-row > input')
  )
    return
  if (document.activeElement?.matches('input, textarea, select, [contenteditable="true"]')) return
  field.focus({ preventScroll: true })
}

function describeError(error: unknown) {
  return error instanceof Error ? error.message : String(error)
}

function fitDraft(field: HTMLTextAreaElement) {
  field.style.height = 'auto'
  field.style.height = field.scrollHeight + 'px'
}

export function Composer({
  ref,
  topicId,
  models,
  defaultModelId,
  busy,
  disabled,
  onSend,
  onStop,
  onSettings,
  onMcp,
  onNewTopic
}: ComposerProps) {
  const input = useRef<HTMLTextAreaElement>(null)
  const modelTrigger = useRef<HTMLButtonElement>(null)
  const fileInput = useRef<HTMLInputElement>(null)
  const [composing, setComposing] = useState(false)
  const serial = useRef(0)
  const [previewId, setPreviewId] = useState<number>()
  const [drafts, setDrafts] = useState<Record<string, Draft>>({})
  const latest = useRef(drafts)
  const key = topicId ?? ''
  const draft = drafts[key] ?? empty
  const { text, items, sending } = draft
  const rows = items.length ? 1 : 2
  const preview = items.find((i) => i.id === previewId)?.attachment
  const selection: Selection = draft.selection ?? {
    mode: 'single',
    choices: defaultModelId ? [{ id: defaultModelId }] : []
  }
  const { selected, warning } = resolveSelection(models, selection)
  const pro = selection.mode === 'pro'
  useImperativeHandle(ref, () => ({
    focus: () => focusMessage(input.current),
    getSelection: () => ({ selected, warning, pro })
  }))
  const locked = disabled || sending
  const unsupported = attachmentWarning(selected, items)
  const failed = items.find((item) => item.error)
  const problem = failed ? failed.file.name + ' · ' + failed.error : warning || unsupported || draft.sendError
  const canSend =
    !busy &&
    !locked &&
    !composing &&
    !warning &&
    !unsupported &&
    !draft.fileError &&
    !failed &&
    (!!text.trim() || !!items.length) &&
    items.every((i) => !i.pending && i.attachment)

  function change(patch: Partial<Draft> | ((d: Draft) => Partial<Draft>)) {
    // A second file event or completed read can arrive before React commits the first update.
    const current = latest.current[key] ?? empty
    const next = { ...current, ...(typeof patch === 'function' ? patch(current) : patch) }
    latest.current = { ...latest.current, [key]: next }
    setDrafts(latest.current)
  }

  useLayoutEffect(() => {
    setPreviewId(undefined)
    setComposing(false)
    if (topicId) focusMessage(input.current)
  }, [topicId, disabled])

  useEffect(() => {
    if (locked || composing) return
    function shortcut(event: KeyboardEvent) {
      if (
        !event.metaKey ||
        event.altKey ||
        event.ctrlKey ||
        event.defaultPrevented ||
        event.repeat ||
        event.isComposing ||
        event.keyCode === 229
      )
        return
      if (event.key.toLowerCase() !== (event.shiftKey ? 'm' : 'i')) return
      const field = input.current
      if (!field || field.closest('[inert]') || document.querySelector('dialog[open], .library-row > input')) return
      event.preventDefault()
      if (event.shiftKey) modelTrigger.current?.click()
      else field.focus({ preventScroll: true })
    }
    window.addEventListener('keydown', shortcut)
    return () => window.removeEventListener('keydown', shortcut)
  }, [locked, composing])

  useLayoutEffect(() => fitDraft(input.current!), [text, key, rows])
  useLayoutEffect(() => {
    const field = input.current!
    const parent = field.parentElement!
    let width = parent.clientWidth
    const observer = new ResizeObserver(() => {
      if (width === parent.clientWidth) return
      width = parent.clientWidth
      fitDraft(field)
    })
    observer.observe(parent)
    return () => observer.disconnect()
  }, [key])

  async function prepare(item: Item, pdf?: Attachment) {
    const update = (patch: Partial<Item>) => {
      const current = latest.current[key]
      if (!current.items.some((i) => i.id === item.id)) return
      change({ items: current.items.map((i) => (i.id === item.id ? { ...i, ...patch } : i)), sendError: undefined })
    }
    if (pdf) update({ pending: true, error: undefined })
    try {
      const result = pdf ? await extractPdfText(pdf) : await readAttachment(item.file)
      update({ ...result, pending: false })
    } catch (error) {
      update({ pending: false, error: describeError(error) })
    }
  }

  function add(files: FileList) {
    const current = latest.current[key] ?? empty
    if (locked || current.sending || !files.length) return
    focusMessage(input.current)
    const batch = Array.from(files, (file) => ({ file, id: ++serial.current, pending: true }))
    const next = [...current.items, ...batch]
    const total = next.reduce((sum, i) => sum + i.file.size, 0)
    if (total > MAX_BYTES) {
      change({ fileError: '本次选择未添加。每条消息的附件合计不能超过 16 MiB。' })
      return
    }
    change({ items: next, fileError: undefined, sendError: undefined })
    for (const item of batch) void prepare(item)
  }

  async function send() {
    if (!canSend || (latest.current[key] ?? empty) !== draft) return
    change({ sending: true, sendError: undefined })
    try {
      await onSend(
        text,
        items.map((i) => i.attachment!),
        selected,
        pro
      )
      change({ text: '', items: [], sending: false })
    } catch (error) {
      change({ sending: false, sendError: describeError(error) })
    }
  }

  const update = (value: string) => change({ text: value, sendError: undefined })
  const ime = useImeEnter(send, update)
  const pickerProps = {
    selected,
    selection,
    disabled: locked,
    focus: () => queueMicrotask(() => focusMessage(input.current)),
    onChange: (next: Selection) => change({ selection: next, sendError: undefined })
  }

  return (
    <div
      data-ui="chat.composer"
      className="inputbar-container rs-composer"
      onDragOver={(event) => {
        if (event.dataTransfer.types.includes('Files')) event.preventDefault()
      }}
      onDrop={(event) => {
        if (!event.dataTransfer.types.includes('Files')) return
        event.preventDefault()
        add(event.dataTransfer.files)
      }}>
      <div className="rs-composer-files" aria-live="polite">
        {items.map((item) => {
          const a = item.attachment
          const pdf = a?.mime === 'application/pdf'
          const image = a?.mime.startsWith('image/')
          return (
            <div key={item.id} className="rs-composer-file" data-pdf={pdf}>
              {a && image ? (
                <img width={18} height={18} alt="" src={'data:' + a.mime + ';base64,' + a.data} />
              ) : (
                <FileText size={14} />
              )}
              <span title={item.file.name}>{item.file.name}</span>
              {item.pending ? (
                '读取中…'
              ) : pdf ? (
                <>
                  <small>原件</small>
                  <Button size="sm" onClick={() => void prepare(item, a)} disabled={locked}>
                    提取文字
                  </Button>
                </>
              ) : item.skipped !== undefined ? (
                <>
                  <small>仅文字{item.skipped > 0 && ' · ' + item.skipped + ' 页无文字'}</small>
                  <Button size="sm" onClick={() => setPreviewId(item.id)}>
                    预览
                  </Button>
                </>
              ) : null}
              <IconButton
                size="sm"
                label={'移除 ' + item.file.name}
                disabled={locked}
                onClick={() =>
                  change((d) => ({ items: d.items.filter((i) => i.id !== item.id), sendError: undefined }))
                }>
                <X size={14} />
              </IconButton>
              {item.error && pdf && (
                <Button
                  size="sm"
                  onClick={() =>
                    change((d) => ({ items: d.items.map((i) => (i.id === item.id ? { ...i, error: undefined } : i)) }))
                  }>
                  保留原件
                </Button>
              )}
            </div>
          )
        })}
      </div>
      <div className="rs-composer-meta" aria-live="polite">
        {items.some((i) => i.skipped !== undefined) && (
          <p>已转换的 PDF 仅发送文字，不含原件和图片，公式和排版可能不完整。</p>
        )}
        {draft.fileError && (
          <p role="alert">
            {draft.fileError}{' '}
            <Button size="sm" onClick={() => change({ fileError: undefined })}>
              知道了
            </Button>
          </p>
        )}
        {problem && <p role="alert">{problem}</p>}
      </div>
      <textarea
        key={key}
        ref={input}
        data-ui="chat.composer.input"
        aria-label="消息"
        rows={rows}
        value={text}
        aria-keyshortcuts="Meta+I"
        placeholder={items.length ? '' : '输入消息，Shift + Enter 换行'}
        readOnly={locked}
        onChange={(event) => update(event.target.value)}
        onPaste={(event) => {
          const data = event.clipboardData
          if (!data.files.length) return
          // WebKit may expose a preview image alongside copied rich text.
          if (
            Array.from(data.files).every((file) => file.type.startsWith('image/')) &&
            data.getData('text/plain') &&
            data.getData('text/html') &&
            !data.getData('text/uri-list').startsWith('file:')
          )
            return
          event.preventDefault()
          add(data.files)
        }}
        onKeyDown={ime.onKeyDown}
        onCompositionStart={(event) => {
          ime.onCompositionStart(event)
          setComposing(true)
        }}
        onCompositionEnd={(event) => {
          ime.onCompositionEnd(event)
          setComposing(false)
        }}
      />
      <div className="rs-composer-actions">
        <input
          key={key}
          type="file"
          hidden
          multiple
          accept={ACCEPT}
          ref={fileInput}
          aria-label="选择附件"
          onChange={(event) => {
            if (event.target.files) add(event.target.files)
            event.target.value = ''
          }}
        />
        <div className="rs-input-tools mac-glass-sidebar-actions">
          {onNewTopic && (
            <IconButton label="新对话" onClick={onNewTopic}>
              <MessageSquarePlus size={16} />
            </IconButton>
          )}
          {onMcp && (
            <IconButton label="管理全局 MCP 服务器" onClick={onMcp}>
              <McpLogo aria-hidden width={16} height={16} />
            </IconButton>
          )}
          <IconButton
            label="添加图片、UTF-8 文本或 PDF，合计最多 16 MiB"
            disabled={locked}
            onClick={() => fileInput.current?.click()}>
            <Plus size={18} />
          </IconButton>
        </div>
        <ModelPicker
          key={'model-' + key}
          anchor={modelTrigger}
          models={models}
          onSettings={onSettings}
          {...pickerProps}
        />
        <DraftTokens text={text} />
        <ResponseSettings key={'effort-' + key} {...pickerProps} />
        {busy ? (
          <IconButton label="停止生成" data-ui="chat.composer.action.pause" onClick={onStop}>
            <CirclePause size={20} />
          </IconButton>
        ) : (
          <IconButton
            label="发送"
            title="发送  Enter"
            data-ui="chat.composer.action.send"
            disabled={!canSend}
            onMouseDown={(event) => {
              if (event.button === 0) event.preventDefault()
            }}
            onClick={() => void send()}>
            <span aria-hidden>
              <ArrowUp size={16} strokeWidth={2.5} />
            </span>
          </IconButton>
        )}
      </div>
      {preview && (
        <Dialog title={preview.name} onClose={() => setPreviewId(undefined)} width={640}>
          <div className="rs-composer-preview">{preview.data}</div>
        </Dialog>
      )}
    </div>
  )
}
