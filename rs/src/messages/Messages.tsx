import {
  Check,
  ChevronLeft,
  ChevronRight,
  CornerDownRight,
  GitBranch,
  Pencil,
  RefreshCw,
  Square,
  Trash2
} from 'lucide-react'
import { memo, useState } from 'react'

import { useImeEnter } from '../composer/useImeEnter'
import { projectBranch, type BranchRow } from '../library/branches'
import { Button, Dialog, IconButton, MessageAnchors } from '../shell'
import { isActive, type Message, type Status } from '../types'
import { CopyButton } from './CopyButton'
import { coalesce, MessageParts, MessageUsage } from './MessageParts'

import './messages.css'

type Action = (id: string) => void

export interface MessagesProps {
  messages: Message[]
  leafId?: string | null
  archived?: boolean
  assistantName?: string
  onBranch: Action
  onReserve?: Action
  onFocusComposer?: () => void
  onDelete: (id: string, awaitingInputOnly?: boolean) => void
  onEdit: (id: string, text: string, role: Message['role']) => void | Promise<void>
  onStop: Action
  onContinue: Action
  onRegenerate: Action
  onApprove: (id: string, callId: string, allow: boolean) => void
}

type Actions = Omit<MessagesProps, 'messages' | 'leafId'>

const statusText: Record<Status, string> = {
  complete: '',
  streaming: '生成中',
  approval: '等待批准',
  running: '工具运行中',
  stopped: '已停止',
  interrupted: '生成中断',
  error: '生成失败',
  length: '已达输出上限'
}

const dateFormat = new Intl.DateTimeFormat('zh-CN', {
  month: '2-digit',
  day: '2-digit',
  hour: '2-digit',
  minute: '2-digit'
})

function EditMessage({
  message,
  text,
  onEdit,
  close
}: {
  message: Message
  text: string
  onEdit: Actions['onEdit']
  close: () => void
}) {
  const [draft, setDraft] = useState(text)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const user = message.role === 'user'
  const valid = draft !== text && Boolean(draft.trim() || (user && message.attachments.length))
  const ime = useImeEnter(save, setDraft, true)

  async function save() {
    if (!valid || saving) return
    setSaving(true)
    setError('')
    try {
      await onEdit(message.id, draft, message.role)
      close()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
      setSaving(false)
    }
  }

  return (
    <Dialog
      title="编辑消息"
      width={600}
      onClose={close}
      footer={
        <>
          <Button onClick={close}>取消</Button>
          <Button variant="primary" disabled={!valid || saving} onClick={save}>
            {user ? '发送到新分支' : '保存为新分支'}
          </Button>
        </>
      }>
      <textarea
        autoFocus
        className="msg-editor"
        aria-label="消息正文"
        value={draft}
        disabled={saving}
        onChange={(event) => setDraft(event.target.value)}
        {...ime}
      />
      {error && (
        <div role="alert" className="msg-error">
          {error}
        </div>
      )}
    </Dialog>
  )
}

function MessageActions({ message, actions }: { message: Message; actions: Actions }) {
  const [dialog, setDialog] = useState<'edit' | 'delete'>()
  const { id, segments, role } = message
  const text = coalesce(segments)
    .filter((s) => s.kind === 'text')
    .map((s) => s.text)
    .join('\n\n')
  const canChange = !actions.archived && !isActive(message)
  const uncertain = segments.some((s) => s.kind === 'tool' && (s.status === 'running' || s.status === 'uncertain'))
  const close = () => setDialog(undefined)
  return (
    <footer className="msg-line msg-actions" data-ui="part:message-actions">
      {role === 'user' && <time>{dateFormat.format(message.createdAt)}</time>}
      {text && <CopyButton label="复制消息" text={text} />}
      {canChange && (
        <IconButton size="sm" label="编辑消息" onClick={() => setDialog('edit')}>
          <Pencil size={15} />
        </IconButton>
      )}
      {canChange && role === 'assistant' && (
        <IconButton size="sm" label="重新生成" onClick={() => actions.onRegenerate(id)}>
          <RefreshCw size={15} />
        </IconButton>
      )}
      {canChange && role === 'assistant' && actions.onReserve && (
        <IconButton size="sm" label="新建分支" onClick={() => actions.onReserve?.(id)}>
          <GitBranch size={15} />
        </IconButton>
      )}
      {canChange && (
        <IconButton size="sm" label="删除消息" onClick={() => setDialog('delete')}>
          <Trash2 size={15} />
        </IconButton>
      )}
      {canChange && role === 'assistant' && message.status !== 'complete' && !uncertain && (
        <Button size="sm" onClick={() => actions.onContinue(id)}>
          <CornerDownRight size={14} />
          继续生成
        </Button>
      )}
      {isActive(message) && (
        <Button size="sm" onClick={() => actions.onStop(id)}>
          <Square size={10} fill="currentColor" />
          停止生成
        </Button>
      )}
      {role === 'assistant' && <MessageUsage message={message} />}
      {dialog === 'edit' && <EditMessage message={message} text={text} onEdit={actions.onEdit} close={close} />}
      {dialog === 'delete' && (
        <Dialog
          title="删除消息？"
          onClose={close}
          footer={
            <>
              <Button onClick={close}>取消</Button>
              <Button
                variant="destructive"
                onClick={() => {
                  actions.onDelete(id)
                  close()
                }}>
                确认删除
              </Button>
            </>
          }>
          将删除这条消息和从它继续的所有分支，删除后无法恢复。
        </Dialog>
      )}
    </footer>
  )
}

function EmptyBranch({ id, actions }: { id: string; actions: Actions }) {
  const [confirm, setConfirm] = useState(false)
  const close = () => setConfirm(false)
  return (
    <article
      data-message-id={id}
      data-awaiting-input="true"
      data-role="user"
      data-ui="chat.message"
      className="msg-row msg-line msg-empty-branch"
      aria-label="待输入">
      <span className="msg-small">待输入</span>
      {!actions.archived && (
        <>
          {actions.onFocusComposer && (
            <Button size="sm" onClick={actions.onFocusComposer}>
              在此分支输入
            </Button>
          )}
          <IconButton size="sm" label="删除待输入分支" onClick={() => setConfirm(true)}>
            <Trash2 size={15} />
          </IconButton>
          {confirm && (
            <Dialog
              title="删除待输入分支？"
              onClose={close}
              footer={
                <>
                  <Button onClick={close}>取消</Button>
                  <Button
                    variant="destructive"
                    onClick={() => {
                      actions.onDelete(id, true)
                      close()
                    }}>
                    删除分支
                  </Button>
                </>
              }>
              将删除这个待输入分支，其他分支会保留。
            </Dialog>
          )}
        </>
      )}
    </article>
  )
}

const MessageView = memo(function MessageView({
  message,
  parallel,
  selected,
  ...actions
}: Actions & {
  message: Message
  parallel: boolean
  selected: boolean
}) {
  const { id, role, model, status, error, finishReason, createdAt } = message
  if (message.awaitingInput) return <EmptyBranch id={id} actions={actions} />
  const assistant = role === 'assistant'
  const modelName = model?.name || model?.model
  const author = assistant ? actions.assistantName || modelName || '助手' : '你'
  return (
    <article
      data-message-id={id}
      className="msg-row"
      data-ui="chat.message"
      data-role={role}
      data-status={status}
      aria-label={author}>
      {assistant && (
        <header className="msg-line">
          <span className="message-identity-pill message-assistant-pill">
            <strong title={author}>{author}</strong>
            {modelName && author !== modelName && <span title={model?.model}>{modelName}</span>}
            {model?.effort === 'pro' && <b>Pro</b>}
          </span>
          <time>{dateFormat.format(createdAt)}</time>
          {parallel && (
            <Button variant="ghost" size="sm" aria-pressed={selected} onClick={() => actions.onBranch(id)}>
              {selected && <Check size={12} />}
              {selected ? '当前分支' : '选用此回答'}
            </Button>
          )}
        </header>
      )}
      <MessageParts message={message} approve={actions.onApprove} runnable={!actions.archived && !isActive(message)} />
      {status !== 'complete' && status !== 'approval' && (
        <div className="msg-status" data-status={status} role="status">
          {statusText[status]}
          {finishReason && !isActive(message) && ' · ' + finishReason}
        </div>
      )}
      {error && (
        <div className="msg-error" role="alert">
          {error}
        </div>
      )}
      <MessageActions message={message} actions={actions} />
    </article>
  )
})

function visibleAnswers({ message, siblings }: BranchRow) {
  return message.groupId ? siblings.filter((m) => m.groupId === message.groupId) : [message]
}

function Row({ row, actions }: { row: BranchRow; actions: Actions }) {
  const { message, siblings } = row
  const parallel = visibleAnswers(row)
  const index = siblings.indexOf(message)
  return (
    <div className="msg-group" data-user={message.role === 'user'} data-parallel={parallel.length > 1}>
      {siblings.length > parallel.length && (
        <nav className="msg-line msg-branches" aria-label="分支">
          <IconButton
            size="sm"
            label="上一分支"
            disabled={index === 0}
            onClick={() => actions.onBranch(siblings[index - 1].id)}>
            <ChevronLeft size={14} />
          </IconButton>
          <span>
            {index + 1} / {siblings.length}
          </span>
          <IconButton
            size="sm"
            label="下一分支"
            disabled={index + 1 === siblings.length}
            onClick={() => actions.onBranch(siblings[index + 1].id)}>
            <ChevronRight size={14} />
          </IconButton>
        </nav>
      )}
      <div className={parallel.length > 1 ? 'msg-parallel' : undefined}>
        {parallel.map((m) => (
          <MessageView
            key={m.id}
            message={m}
            {...actions}
            parallel={parallel.length > 1}
            selected={m.id === message.id}
          />
        ))}
      </div>
    </div>
  )
}

export function Messages({ messages, leafId, ...actions }: MessagesProps) {
  const rows = projectBranch(messages, leafId)
  const hidden = new Set(messages.filter(isActive))
  if (hidden.size) {
    for (const row of rows) {
      for (const answer of visibleAnswers(row)) hidden.delete(answer)
    }
  }
  return (
    <div className="rs-messages">
      <MessageAnchors rows={rows} />
      {rows.map((row) => (
        <Row key={row.message.groupId || row.message.id} row={row} actions={actions} />
      ))}
      {Array.from(hidden, (m, i) => {
        const name = m.model?.name || m.model?.model || actions.assistantName || '助手'
        return (
          <div className="msg-line" key={m.id}>
            <Button size="sm" variant="ghost" onClick={() => actions.onBranch(m.id)}>
              查看其他分支 {i + 1} · {name} · {statusText[m.status]}
            </Button>
            <Button
              size="sm"
              aria-label={'停止其他分支 ' + (i + 1) + ' · ' + name}
              onClick={() => actions.onStop(m.id)}>
              <Square size={10} fill="currentColor" />
              停止生成
            </Button>
          </div>
        )
      })}
    </div>
  )
}
