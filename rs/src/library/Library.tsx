import { invoke } from '@tauri-apps/api/core'
import { Archive, ArchiveRestore, Ellipsis, MessageSquarePlus, Pencil, Plus, Search, Trash2 } from 'lucide-react'
import {
  type KeyboardEvent,
  type Ref,
  useEffect,
  useEffectEvent,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState
} from 'react'

import { useImeEnter } from '../composer/useImeEnter'
import { Button, Dialog, IconButton, SegmentedControl } from '../shell'
import type { Assistant, Topic } from '../types'

import './library.css'

export interface LibraryIndex {
  assistants: Assistant[]
  topics: Topic[]
  topicId: string | null
}

export interface LibraryHandle {
  editAssistant(id?: string): void
  search(): void
  newTopic(): void
}

interface LibraryProps extends LibraryIndex {
  ref?: Ref<LibraryHandle>
  onOpen(topicId: string, messageId?: string): void
  onChanged(topicId?: string): void
}

type Change =
  | { kind: 'createAssistant'; name: string; prompt: string }
  | { kind: 'updateAssistant'; id: string; name: string; prompt: string }
  | { kind: 'deleteAssistant' | 'deleteTopic'; id: string }
  | { kind: 'createTopic'; assistantId: string; title: string }
  | { kind: 'renameTopic'; id: string; title: string }
  | { kind: 'archiveTopic'; id: string; archived: boolean }

type Editor = { kind: 'assistant'; assistant?: Assistant } | { kind: 'topic'; topic: Topic }
export const loadLibrary = () => invoke<LibraryIndex>('library_index')
export const selectBranch = (topicId: string, messageId: string) =>
  invoke<void>('select_branch', { topicId, messageId })
export const selectTopic = (topicId: string) => invoke<void>('select_topic', { topicId })

function EditorDialog({
  editor,
  lastAssistant,
  save,
  close,
  busy,
  error
}: {
  editor: Editor
  lastAssistant: boolean
  save(change: Change): void
  close(): void
  busy: boolean
  error: string
}) {
  const form = useId()
  const assistant = editor.kind === 'assistant' ? editor.assistant : undefined
  const topic = editor.kind === 'topic' ? editor.topic : undefined
  const entity = topic ?? assistant
  const kind = topic ? '话题' : '助手'
  const original = topic?.title ?? assistant?.name ?? ''
  const [name, setName] = useState(original)
  const [prompt, setPrompt] = useState(assistant?.prompt ?? '')
  const [deleting, setDeleting] = useState(false)
  const nameInput = useRef<HTMLInputElement>(null)
  const ime = useImeEnter(() => nameInput.current?.form?.requestSubmit(), setName)
  if (deleting && entity) {
    return (
      <Dialog
        title={`永久删除${kind}？`}
        onClose={close}
        footer={
          <>
            <Button autoFocus disabled={busy} onClick={close}>
              取消
            </Button>
            <Button
              disabled={busy}
              variant="destructive"
              onClick={() => save({ kind: topic ? 'deleteTopic' : 'deleteAssistant', id: entity.id })}>
              永久删除
            </Button>
          </>
        }>
        <div className="library-editor">
          <p>
            「{original}」及其{topic ? '全部消息和分支' : '全部话题（含归档）、消息和分支'}将一并删除，无法恢复。
          </p>
          {error && <p role="alert">{error}</p>}
        </div>
      </Dialog>
    )
  }

  return (
    <Dialog
      title={entity ? `编辑${kind}` : '新建助手'}
      width={topic ? 460 : 560}
      onClose={close}
      footer={
        <>
          {entity && (
            <IconButton
              label={`删除${kind}`}
              disabled={busy || (!topic && lastAssistant)}
              onClick={() => setDeleting(true)}>
              <Trash2 size={16} />
            </IconButton>
          )}
          {topic && (
            <Button
              variant="ghost"
              disabled={busy}
              onClick={() => save({ kind: 'archiveTopic', id: topic.id, archived: !topic.archived })}>
              {topic.archived ? <ArchiveRestore size={16} /> : <Archive size={16} />}
              {topic.archived ? '恢复' : '归档'}
            </Button>
          )}
          <span style={{ flex: 1 }} />
          <Button disabled={busy} onClick={close}>
            取消
          </Button>
          <Button type="submit" form={form} variant="primary" disabled={busy || !name.trim()}>
            {entity ? '保存' : '创建'}
          </Button>
        </>
      }>
      <form
        id={form}
        className="library-editor"
        onSubmit={(event) => {
          event.preventDefault()
          const value = name.trim()
          if (!value || busy) return
          if (topic) save({ kind: 'renameTopic', id: topic.id, title: value })
          else if (assistant) save({ kind: 'updateAssistant', id: assistant.id, name: value, prompt })
          else save({ kind: 'createAssistant', name: value, prompt })
        }}>
        <label>
          {kind + '名称'}
          <input
            ref={nameInput}
            required
            autoFocus
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={topic ? '输入对话名' : '给助手起个名字'}
            {...ime}
          />
        </label>
        {!topic && (
          <label>
            系统提示词
            <textarea rows={6} value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder="可选" />
          </label>
        )}
        {assistant && lastAssistant && <small>至少需要保留一个助手。</small>}
        {error && <p role="alert">{error}</p>}
      </form>
    </Dialog>
  )
}

const views = [
  { value: 'assistants', label: '助手' },
  { value: 'topics', label: '话题' }
] as const

export function Library({ ref, assistants, topics, topicId, onOpen, onChanged }: LibraryProps) {
  const input = useRef<HTMLInputElement>(null)
  const renameField = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const focusSelected = useRef(false)
  const current = topics.find((topic) => topic.id === topicId)
  const [view, setView] = useState<'assistants' | 'topics'>('assistants')
  const [archived, setArchived] = useState(current?.archived ?? false)
  const [editor, setEditor] = useState<Editor>()
  const [renaming, setRenaming] = useState<string>()
  const [query, setQuery] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const assistant = assistants.find((item) => item.id === current?.assistantId) ?? assistants[0]
  const filter = query.trim().toLowerCase()
  const visible = topics.filter(
    (topic) =>
      topic.assistantId === assistant?.id &&
      topic.archived === archived &&
      (!filter || topic.title.toLowerCase().includes(filter))
  )
  const selected =
    view === 'topics'
      ? visible.findIndex((topic) => topic.id === topicId)
      : assistants.findIndex((item) => item.id === assistant?.id)

  useEffect(() => {
    setArchived(current?.archived ?? false)
    setQuery('')
  }, [current?.id, current?.archived])

  // The list can first mount inside a hidden sidebar, with no layout until it opens.
  useLayoutEffect(() => {
    if (selected < 0) return
    const viewport = list.current!
    const row = viewport.children[selected]
    if (focusSelected.current) {
      row.querySelector('button')?.focus()
      focusSelected.current = false
    }
    const reveal = () => row.scrollIntoView({ block: 'nearest' })
    if (viewport.clientHeight) reveal()
    const observer = new ResizeObserver(reveal)
    observer.observe(viewport)
    return () => observer.disconnect()
  }, [selected, topicId, archived, view, renaming])

  function navigate(event: KeyboardEvent<HTMLElement>) {
    if (editor || event.nativeEvent.isComposing || event.metaKey || event.altKey || event.ctrlKey || event.shiftKey)
      return
    const target = event.target as HTMLElement
    if (target !== input.current && !target.matches('[data-topic-id], [data-assistant-id]')) return
    if (event.key === 'Escape' && query) {
      event.preventDefault()
      setQuery('')
      input.current?.focus()
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return
    const buttons = Array.from(
      list.current!.querySelectorAll<HTMLButtonElement>('[data-topic-id], [data-assistant-id]')
    )
    const index = buttons.findIndex((button) => button === target)
    const next = event.key === 'ArrowDown' ? buttons[index + 1] : index === 0 ? input.current : buttons[index - 1]
    if (next) {
      event.preventDefault()
      next.focus()
    }
  }

  const close = () => {
    setError('')
    setEditor(undefined)
  }

  async function save(change: Change) {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      const id = await invoke<string | null>('library_change', { change })
      close()
      setQuery('')
      if (change.kind === 'renameTopic') setRenaming(undefined)
      if (id) setArchived(false)
      onChanged(id ?? undefined)
    } catch (reason) {
      setError(String(reason))
      if (change.kind === 'renameTopic' && focusSelected.current) renameField.current?.focus()
    } finally {
      setBusy(false)
    }
  }

  function newTopic() {
    if (assistant && !editor) void save({ kind: 'createTopic', assistantId: assistant.id, title: '新话题' })
  }

  useImperativeHandle(ref, () => ({
    editAssistant(id?: string) {
      const target = id ? assistants.find((item) => item.id === id) : assistant
      if (target && !editor && !busy) setEditor({ kind: 'assistant', assistant: target })
    },
    search() {
      setView('topics')
      window.setTimeout(() => {
        input.current?.focus()
        input.current?.select()
      })
    },
    newTopic
  }))

  const open = (id: string) => {
    if (id === current?.id) setArchived(current.archived)
    setQuery('')
    setError('')
    onOpen(id)
  }

  function finishRename(topic: Topic, value: string) {
    const title = value.trim()
    if (title && title !== topic.title) void save({ kind: 'renameTopic', id: topic.id, title })
    else {
      setError('')
      setRenaming(undefined)
    }
  }

  const rename = useImeEnter(
    () => {
      focusSelected.current = true
      renameField.current?.blur()
    },
    () => {}
  )

  function selectAssistant(id: string) {
    setQuery('')
    if (id === assistant?.id && current) {
      focusSelected.current = true
      setArchived(current.archived)
      setView('topics')
      return
    }
    const next = topics.find((t) => t.assistantId === id && !t.archived)
    if (next) open(next.id)
    else void save({ kind: 'createTopic', assistantId: id, title: '新话题' })
  }

  const shortcut = useEffectEvent((event: globalThis.KeyboardEvent) => {
    if (
      !event.metaKey ||
      event.shiftKey ||
      event.ctrlKey ||
      event.defaultPrevented ||
      event.isComposing ||
      busy ||
      editor ||
      renaming ||
      document.querySelector('dialog[open]')
    )
      return
    if (!event.altKey && event.key.toLowerCase() === 't' && current) {
      event.preventDefault()
      setEditor({ kind: 'topic', topic: current })
      return
    }
    if (!event.altKey || !['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(event.key)) return
    event.preventDefault()
    const changeAssistant = event.key === 'ArrowRight' || event.key === 'ArrowLeft'
    const delta = event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : -1
    const items = changeAssistant ? assistants : topics.filter((t) => t.assistantId === assistant?.id && !t.archived)
    const selectedId = changeAssistant ? assistant?.id : topicId
    const index = items.findIndex((item) => item.id === selectedId)
    const next = items[index === -1 ? 0 : (index + delta + items.length) % items.length]
    if (!next || next.id === selectedId) return
    if (!changeAssistant) return open(next.id)
    const blank = topics.find(
      (t) => t.assistantId === next.id && !t.archived && !t.activeLeafId && t.title === '新话题'
    )
    if (blank) open(blank.id)
    else void save({ kind: 'createTopic', assistantId: next.id, title: '新话题' })
  })

  useEffect(() => {
    window.addEventListener('keydown', shortcut)
    return () => window.removeEventListener('keydown', shortcut)
  }, [])

  return (
    <nav className="rs-library" aria-label="助手与话题" onKeyDown={navigate}>
      <SegmentedControl
        label="助手与话题"
        options={views}
        value={view}
        onChange={(value) => {
          setQuery('')
          setView(value)
        }}
      />
      <div className="library-pane mac-glass-list-surface">
        {error && !editor && <p role="alert">{error}</p>}
        {view === 'assistants' ? (
          <>
            <div className="library-add mac-glass-sidebar-actions">
              <Button aria-label="新建助手" variant="ghost" onClick={() => setEditor({ kind: 'assistant' })}>
                <Plus size={16} />
                添加助手
              </Button>
              <IconButton
                label="编辑助手"
                disabled={!assistant}
                onClick={() => setEditor({ kind: 'assistant', assistant })}>
                <Ellipsis size={16} />
              </IconButton>
            </div>
            <div className="library-list" ref={list} key="assistants">
              {assistants.map((item) => (
                <div key={item.id} className="library-row mac-resource-row" data-selected={item.id === assistant?.id}>
                  <button
                    data-assistant-id={item.id}
                    title={item.name}
                    aria-current={item.id === assistant?.id ? 'page' : undefined}
                    disabled={busy}
                    onClick={() => selectAssistant(item.id)}>
                    <span>{item.name}</span>
                  </button>
                  <IconButton
                    size="sm"
                    label={`编辑助手「${item.name}」`}
                    onClick={() => setEditor({ kind: 'assistant', assistant: item })}>
                    <Pencil size={14} />
                  </IconButton>
                  <IconButton
                    size="sm"
                    label={`为「${item.name}」新建话题`}
                    disabled={busy}
                    onClick={() => save({ kind: 'createTopic', assistantId: item.id, title: '新话题' })}>
                    <MessageSquarePlus size={14} />
                  </IconButton>
                </div>
              ))}
            </div>
          </>
        ) : (
          <>
            <div className="library-search">
              <Search aria-hidden size={12} />
              <input
                ref={input}
                type="search"
                aria-label="搜索对话"
                placeholder="搜索对话..."
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
              <IconButton
                size="sm"
                label="已归档"
                aria-pressed={archived}
                title={archived ? '返回话题' : '已归档'}
                onClick={() => {
                  setQuery('')
                  setArchived(!archived)
                }}>
                <Archive size={14} />
              </IconButton>
            </div>
            <div ref={list} className="library-list" data-ui="chat.topic-list" key={assistant?.id + String(archived)}>
              {!visible.length && <p role="status">{archived ? '暂无归档话题' : '暂无对话'}</p>}
              {visible.map((topic) => (
                <div key={topic.id} className="library-row mac-resource-row" data-selected={topic.id === topicId}>
                  {renaming === topic.id ? (
                    <input
                      ref={renameField}
                      autoFocus
                      readOnly={busy}
                      aria-label="编辑对话名"
                      defaultValue={topic.title}
                      onCompositionStart={rename.onCompositionStart}
                      onCompositionEnd={rename.onCompositionEnd}
                      onFocus={(event) => event.currentTarget.select()}
                      onBlur={(event) => finishRename(topic, event.currentTarget.value)}
                      onKeyDown={(event) => {
                        if (busy || event.nativeEvent.isComposing || event.keyCode === 229) return
                        if (event.key === 'Escape') {
                          event.preventDefault()
                          focusSelected.current = true
                          event.currentTarget.value = topic.title
                          setError('')
                          setRenaming(undefined)
                        }
                        rename.onKeyDown(event)
                      }}
                    />
                  ) : (
                    <>
                      <button
                        data-topic-id={topic.id}
                        title={topic.title}
                        aria-current={topic.id === topicId ? 'page' : undefined}
                        onClick={() => open(topic.id)}
                        onDoubleClick={() => setRenaming(topic.id)}>
                        <span>{topic.title}</span>
                      </button>
                      <IconButton
                        size="sm"
                        label={`管理话题「${topic.title}」`}
                        title={topic.id === topicId ? '编辑话题  ⌘T' : '编辑话题'}
                        onClick={() => setEditor({ kind: 'topic', topic })}>
                        <Ellipsis size={16} />
                      </IconButton>
                      <IconButton
                        size="sm"
                        label={topic.archived ? '恢复话题' : '归档话题'}
                        disabled={busy}
                        onClick={() => save({ kind: 'archiveTopic', id: topic.id, archived: !topic.archived })}>
                        {topic.archived ? <ArchiveRestore size={14} /> : <Archive size={14} />}
                      </IconButton>
                    </>
                  )}
                </div>
              ))}
            </div>
          </>
        )}
      </div>
      {editor && (
        <EditorDialog
          editor={editor}
          lastAssistant={assistants.length === 1}
          save={save}
          close={() => {
            if (!busy) close()
          }}
          busy={busy}
          error={error}
        />
      )}
    </nav>
  )
}
