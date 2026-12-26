import { CopyPlus, GitBranch, Trash2 } from 'lucide-react'
import { useLayoutEffect, useRef, useState } from 'react'

import { Button, Dialog } from '../shell'
import type { deletionPlan, Vertex } from './layout'

export type MenuTarget = {
  entry: Vertex
  x: number
  y: number
  deletion: ReturnType<typeof deletionPlan>
}

export type BranchAction =
  | { kind: 'reserve' | 'copy' }
  | {
      kind: 'delete'
      rangeIds: string[]
      awaitingInputOnly: boolean
    }

export function BranchMenu({
  target,
  archived,
  onClose,
  onAction
}: {
  target: MenuTarget
  archived: boolean
  onClose: () => void
  onAction: (action: BranchAction) => void
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const [confirm, setConfirm] = useState(false)
  const { entry, x, y, deletion } = target
  useLayoutEffect(() => {
    if (confirm) return
    const element = dialog.current!
    element.showModal()
    function position() {
      element.style.left = Math.max(8, Math.min(x, innerWidth - element.offsetWidth - 8)) + 'px'
      element.style.top = Math.max(8, Math.min(y, innerHeight - element.offsetHeight - 8)) + 'px'
    }
    position()
    window.addEventListener('resize', position)
    return () => {
      window.removeEventListener('resize', position)
      element.close()
    }
  }, [confirm, x, y])

  if (confirm && deletion) {
    const { rangeIds, awaitingInputOnly } = deletion
    return (
      <Dialog
        title="删除此分支？"
        onClose={onClose}
        footer={
          <>
            <Button onClick={onClose}>取消</Button>
            <Button variant="destructive" onClick={() => onAction({ kind: 'delete', rangeIds, awaitingInputOnly })}>
              删除分支
            </Button>
          </>
        }>
        {awaitingInputOnly ? '将删除这个待输入分支。' : '将永久删除此分支独有的 ' + rangeIds.length + ' 条消息。'}
        共享消息和其他分支会保留。此操作无法撤销。
      </Dialog>
    )
  }

  return (
    <dialog
      ref={dialog}
      className="branch-menu"
      aria-label="分支操作"
      onCancel={(event) => {
        event.preventDefault()
        onClose()
      }}
      onContextMenu={(event) => {
        event.preventDefault()
        onClose()
      }}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose()
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return
        event.preventDefault()
        const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('button:enabled'))
        const index = items.indexOf(document.activeElement as HTMLButtonElement)
        items[(index + items.length + (event.key === 'ArrowDown' ? 1 : -1)) % items.length].focus()
      }}>
      <div role="menu" aria-label="分支操作">
        {!archived && entry.node.role === 'assistant' && (
          <Button role="menuitem" variant="ghost" onClick={() => onAction({ kind: 'reserve' })}>
            <GitBranch size={14} />
            分支
          </Button>
        )}
        <Button role="menuitem" variant="ghost" onClick={() => onAction({ kind: 'copy' })}>
          <CopyPlus size={14} />
          复制为新对话
        </Button>
        {!archived && deletion && (
          <Button
            role="menuitem"
            variant="ghost"
            className="branch-delete"
            disabled={deletion.pending}
            title={deletion.pending ? '生成中无法删除' : undefined}
            onClick={() => setConfirm(true)}>
            <Trash2 size={14} />
            删除分支
          </Button>
        )}
      </div>
    </dialog>
  )
}
