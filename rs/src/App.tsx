import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { X } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { AnswerFeed, later, type AnswerFrame } from './answerFeed'
import { Branches, BranchButton } from './branches/Branches'
import { Composer, type ComposerHandle } from './composer/Composer'
import { Legacy } from './legacy/Legacy'
import {
  Library,
  type LibraryHandle,
  type LibraryIndex,
  loadLibrary,
  selectBranch,
  selectTopic
} from './library/Library'
import { Mcp } from './mcp/Mcp'
import { Messages, type MessagesProps } from './messages/Messages'
import { GlobalSearch, useRecentTopic } from './search/GlobalSearch'
import { Appearance, useAppearance } from './settings/Appearance'
import { Settings, type AppSettings } from './settings/Settings'
import { SettingsRecovery } from './settings/SettingsRecovery'
import { Dialog, IconButton, Shell, type ShellHandle } from './shell'
import { isActive, type Attachment, type Message, type ModelConfig } from './types'

import './app.css'

type Panel = 'search' | 'settings' | 'legacy' | 'mcp'
type Page = { library: LibraryIndex; messages: Message[] }
type Pending = { updates: Map<string, Message> }

export function App({ python }: { python: Promise<string> }) {
  const [feed] = useState(() => new AnswerFeed())
  const [page, setPage] = useState<Page>()
  const [settings, setSettings] = useState<AppSettings>()
  const [branches, setBranches] = useState(false)
  const [panel, setPanel] = useState<Panel>()
  const [error, setError] = useState('')
  const [boot, setBoot] = useState(0)
  const pending = useRef<Pending | null>(null)
  const shell = useRef<ShellHandle>(null)
  const library = useRef<LibraryHandle>(null)
  const composer = useRef<ComposerHandle>(null)
  const topicId = page?.library.topicId
  useRecentTopic(topicId)
  const topic = page?.library.topics.find((t) => t.id === topicId)
  const assistant = page?.library.assistants.find((a) => a.id === topic?.assistantId)
  const report = useCallback((reason: unknown) => setError(String(reason)), [])

  const appearance = useAppearance(report)
  const refresh = useCallback(
    async (locate?: string) => {
      // A streaming update may arrive between reading the index and receiving a topic snapshot.
      const incoming: Pending = { updates: new Map() }
      pending.current = incoming
      try {
        const index = await loadLibrary()
        const messages = index.topicId ? await invoke<Message[]>('messages', { topicId: index.topicId }) : []
        if (pending.current !== incoming) return
        setPage({ library: index, messages: messages.map((m) => feed.current(later(m, incoming.updates.get(m.id)))) })
        if (locate) requestAnimationFrame(() => shell.current?.showMessage(locate))
      } finally {
        if (pending.current === incoming) pending.current = null
      }
    },
    [feed]
  )

  const open = useCallback(
    async (id: string, messageId?: string) => {
      setError('')
      if (messageId) await selectBranch(id, messageId)
      else await selectTopic(id)
      await refresh(messageId)
    },
    [refresh]
  )

  const search = useCallback(() => setPanel('search'), [])
  const editAssistant = useCallback((assistantId: string) => library.current?.editAssistant(assistantId), [])
  const newTopic = useCallback(() => library.current?.newTopic(), [])
  const showSettings = useCallback(() => setPanel('settings'), [])
  const showMcp = useCallback(() => setPanel('mcp'), [])
  const close = useCallback(() => setPanel(undefined), [])

  useEffect(() => {
    let active = true
    const remove: UnlistenFn[] = []
    function register(unlisten: UnlistenFn) {
      if (active) remove.push(unlisten)
      else unlisten()
    }
    async function connect() {
      const answer = listen<AnswerFrame>('answer', ({ payload }) => {
        if (!active) return
        const next = feed.receive(payload)
        if (!next) return
        const cache = pending.current?.updates
        if (cache) cache.set(next.id, later(next, cache.get(next.id)))
        setPage((old) => {
          if (!old || old.library.topicId !== next.topicId) return old
          const index = old.messages.findIndex((m) => m.id === next.id)
          if (index === -1 || later(old.messages[index], next) !== next) return old
          const messages = old.messages.slice()
          messages[index] = next
          return { ...old, messages }
        })
      }).then(register)
      const menus = listen<string>('desktop-action', ({ payload: action }) => {
        if (document.querySelector('dialog[open]')) return
        if (action === 'settings') showSettings()
        else if (action === 'search') search()
        else if (action === 'new-topic') newTopic()
        else if (action === 'toggle-sidebar') shell.current?.toggleSidebar()
      }).then(register)
      const [config] = await Promise.all([invoke<AppSettings>('get_settings'), answer, menus])
      if (!active) return
      setSettings(config)
      await refresh()
      const warning = await python
      if (active && warning) report(warning)
    }
    setError('')
    void connect().catch((e) => {
      if (active) report(e)
    })
    return () => {
      active = false
      pending.current = null
      remove.forEach((f) => f())
    }
  }, [boot, feed, newTopic, python, refresh, report, search, showSettings])

  const submit = useCallback(
    async (text: string, attachments: Attachment[], models: ModelConfig[], pro: boolean, editId?: string) => {
      if (!topicId) throw new Error('请先新建话题。')
      setError('')
      await invoke('send', {
        input: { topicId, text, attachments, models: models.map(({ id, effort }) => ({ id, effort })), pro, editId }
      })
      // Once committed, a failed refresh must not leave a draft that looks unsent.
      await refresh().then(() => requestAnimationFrame(() => shell.current?.scrollToBottom()), report)
    },
    [refresh, report, topicId]
  )

  const actions = useMemo<Omit<MessagesProps, 'messages' | 'leafId'>>(() => {
    const change = (command: string, messageId: string) => {
      setError('')
      void invoke(command, { messageId })
        .then(() => refresh())
        .catch(report)
    }
    const branchAction = async (messageId: string, action: object) => {
      await invoke('branch_action', { topicId, messageId, action })
      await refresh()
    }
    const focus = () => requestAnimationFrame(() => composer.current?.focus())
    return {
      archived: topic?.archived,
      assistantName: assistant?.name,
      onBranch: (messageId) => {
        if (topicId) void open(topicId, messageId).catch(report)
      },
      onReserve: (messageId) => {
        void branchAction(messageId, { kind: 'reserve' }).then(focus).catch(report)
      },
      onFocusComposer: focus,
      onDelete: (messageId, awaitingInputOnly) => {
        if (awaitingInputOnly)
          void branchAction(messageId, { kind: 'delete', awaitingInputOnly: true, rangeIds: [messageId] }).catch(report)
        else change('delete_message', messageId)
      },
      onRegenerate: (messageId) => change('regenerate', messageId),
      onContinue: (messageId) => change('resume', messageId),
      onStop: (messageId) => {
        void invoke('stop', { messageId }).catch(report)
      },
      onApprove: (messageId, callId, allow) => {
        void invoke('approve', { messageId, callId, allow }).catch(report)
      },
      onEdit: async (messageId, text, role) => {
        if (role === 'assistant') return submit(text, [], [], false, messageId)
        const choice = composer.current?.getSelection()
        if (!choice) throw new Error('请先选择模型。')
        if (choice.warning) throw new Error(choice.warning)
        await submit(text, [], choice.selected, choice.pro, messageId)
      }
    }
  }, [assistant?.name, open, refresh, report, submit, topicId, topic?.archived])

  if (!page || !settings) {
    return (
      <main className="rs-loading" data-tauri-drag-region="">
        {error ? <SettingsRecovery error={error} onRetry={() => setBoot((n) => n + 1)} /> : <p>正在打开资料…</p>}
      </main>
    )
  }
  const { messages } = page
  const active = messages.filter(isActive)
  return (
    <>
      <Shell
        ref={shell}
        title={topic?.title ?? 'Neutron Studio RS'}
        subtitle={assistant?.name}
        sidebarWidth={appearance.options.sidebarWidth}
        onSidebarWidth={(sidebarWidth) => appearance.update({ sidebarWidth })}
        theme={appearance.options.theme}
        onTheme={(theme) => appearance.update({ theme })}
        topicId={topic?.id ?? null}
        empty={!messages.length}
        onSearch={search}
        onNewTopic={newTopic}
        onSettings={showSettings}
        onMcp={showMcp}
        onLegacy={() => setPanel('legacy')}
        onEditAssistant={assistant ? () => editAssistant(assistant.id) : undefined}
        branch={topic && <BranchButton open={branches} onClick={() => setBranches((v) => !v)} />}
        inspector={
          branches &&
          topic && (
            <Branches
              key={topic.id}
              topic={topic}
              messages={messages}
              onChanged={refresh}
              onFocusComposer={() => composer.current?.focus()}
              onBranch={actions.onBranch}
              onLocate={(id) => shell.current?.showMessage(id)}
              onClose={() => setBranches(false)}
            />
          )
        }
        notice={
          error ? (
            <div role="alert" className="rs-error">
              {error}
              <IconButton label="关闭提示" onClick={() => setError('')}>
                <X size={14} />
              </IconButton>
            </div>
          ) : (
            topic?.archived && <span>当前话题已归档，恢复后可以继续对话。</span>
          )
        }
        sidebar={
          <Library
            ref={library}
            {...page.library}
            onChanged={() => {
              void refresh().catch(report)
            }}
            onOpen={(id, messageId) => {
              void open(id, messageId).catch(report)
            }}
          />
        }
        composer={
          <Composer
            ref={composer}
            topicId={topic?.id ?? null}
            models={settings.models}
            defaultModelId={settings.defaultModel}
            busy={active.length > 0}
            disabled={!topic || topic.archived}
            onSend={submit}
            onStop={() => active.forEach((m) => actions.onStop(m.id))}
            onSettings={showSettings}
            onNewTopic={newTopic}
            onMcp={showMcp}
          />
        }>
        <Messages messages={messages} leafId={topic?.activeLeafId} {...actions} />
      </Shell>
      {panel === 'search' && (
        <GlobalSearch
          library={page.library}
          onClose={close}
          onOpen={(id, messageId) => {
            void open(id, messageId).catch(report)
          }}
          onAssistant={editAssistant}
        />
      )}
      {panel === 'settings' && (
        <Settings
          settings={settings}
          onSaved={setSettings}
          onClose={close}
          mcp={<Mcp embedded />}
          appearance={<Appearance {...appearance} />}
        />
      )}
      {panel === 'legacy' && (
        <Dialog width={900} title="旧版资料 · 只读" onClose={close}>
          <Legacy />
        </Dialog>
      )}
      {panel === 'mcp' && (
        <Dialog width={740} title="MCP 工具与资源" onClose={close}>
          <Mcp />
        </Dialog>
      )}
    </>
  )
}
