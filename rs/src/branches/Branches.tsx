import { invoke } from '@tauri-apps/api/core'
import { GitBranch, Maximize2, Minimize2, PanelRight, X } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'

import { IconButton } from '../shell'
import { isActive, type Message, type Topic } from '../types'
import { BranchMap } from './BranchMap'
import { BranchMenu, type BranchAction, type MenuTarget } from './BranchMenu'
import { type BranchNode, deletionPlan, layout } from './layout'

import './Branches.css'

export function BranchButton({ open, onClick }: { open: boolean; onClick: () => void }) {
  return (
    <IconButton className="branch-toggle" size="sm" label="分支管理" aria-pressed={open} onClick={onClick}>
      <GitBranch size={14} />
    </IconButton>
  )
}

interface Props {
  topic: Topic
  messages?: readonly Message[]
  onBranch: (id: string) => void
  onLocate?: (id: string) => void
  onChanged: () => void | Promise<void>
  onFocusComposer: () => void
  onClose: () => void
}

export function Branches({ topic, messages, onBranch, onLocate, onChanged, onFocusComposer, onClose }: Props) {
  const [full, setFull] = useState(false)
  const panel = useRef<HTMLElement>(null)
  const [menu, setMenu] = useState<MenuTarget>()
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<{ text: string; failed?: boolean }>()
  const [nodes, setNodes] = useState<BranchNode[]>()
  const [error, setError] = useState('')
  const live = messages?.filter(isActive)
  const active = live?.length
  useEffect(() => {
    if (!notice || notice.failed) return
    const timer = window.setTimeout(() => setNotice(undefined), 2500)
    return () => window.clearTimeout(timer)
  }, [notice])

  async function change(action: BranchAction) {
    if (!menu || busy) return
    setBusy(true)
    setMenu(undefined)
    setNotice(undefined)
    try {
      await invoke('branch_action', { topicId: topic.id, messageId: menu.entry.node.id, action })
      await onChanged()
      if (action.kind === 'reserve' && !active && panel.current) onFocusComposer()
      setNotice({ text: { reserve: '新分支已创建', copy: '已复制为新对话', delete: '删除成功' }[action.kind] })
    } catch (reason) {
      setNotice({ text: String(reason), failed: true })
    } finally {
      setBusy(false)
    }
  }

  useEffect(() => {
    if (busy) return
    let cancelled = false
    setError('')
    invoke<BranchNode[]>('branch_outline', { topicId: topic.id }).then(
      (value) => {
        if (!cancelled) setNodes(value)
      },
      (reason) => {
        if (!cancelled) setError(String(reason))
      }
    )
    return () => {
      cancelled = true
    }
  }, [topic.id, topic.updatedAt, active, messages?.length, busy])

  const tree = useMemo(() => layout(nodes ?? [], topic.activeLeafId, !full), [nodes, topic.activeLeafId, full])
  const Size = full ? Minimize2 : Maximize2
  return (
    <aside ref={panel} className="rs-branches" aria-label="分支管理" data-full={full} aria-busy={busy}>
      <header>
        <h2>分支管理</h2>
        <IconButton label={full ? '最小化' : '最大化'} size="sm" onClick={() => setFull(!full)}>
          <Size size={14} />
        </IconButton>
        <IconButton label="关闭侧边栏" size="sm" onClick={onClose}>
          <PanelRight size={16} />
        </IconButton>
      </header>
      <div className="branch-stats">
        <span title={topic.title}>{topic.title}</span> · {tree.count} 分支 · {nodes?.length ?? 0} 节点
      </div>
      {error ? (
        <div className="branch-state" role="alert">
          {error}
        </div>
      ) : !nodes?.length ? (
        <div className="branch-state">{nodes ? '无结果' : '加载中…'}</div>
      ) : (
        <BranchMap
          tree={tree}
          topicId={topic.id}
          live={live}
          onMenu={(entry, x, y) => {
            if (!busy) setMenu({ entry, x, y, deletion: deletionPlan(tree, entry) })
          }}
          onSelect={(entry) => {
            if (busy || (entry.current && entry.node.awaitingInput)) return
            if (entry.current && onLocate) onLocate(entry.node.id)
            else onBranch(entry.node.id)
          }}
        />
      )}
      {menu && (
        <BranchMenu target={menu} archived={topic.archived} onAction={change} onClose={() => setMenu(undefined)} />
      )}
      {notice && (
        <div className="branch-notice" role={notice.failed ? 'alert' : 'status'}>
          {notice.text}
          {notice.failed && (
            <IconButton label="关闭提示" size="sm" onClick={() => setNotice(undefined)}>
              <X size={14} />
            </IconButton>
          )}
        </div>
      )}
    </aside>
  )
}
