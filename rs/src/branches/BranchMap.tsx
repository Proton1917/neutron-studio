import { invoke } from '@tauri-apps/api/core'
import { Minus, Plus, Scan } from 'lucide-react'
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent } from 'react'
import { createPortal } from 'react-dom'

import { MessageParts } from '../messages/MessageParts'
import { IconButton } from '../shell'
import type { Message, Status } from '../types'
import { type BranchNode, type Tree, type Vertex, clampZoom, frameTree, height, row } from './layout'

const labels: Record<Status, string> = {
  complete: '完成',
  streaming: '生成中',
  approval: '等待批准',
  running: '执行中',
  stopped: '已暂停',
  interrupted: '已中断',
  error: '错误',
  length: '长度上限'
}
const role = { assistant: '助手', user: '用户' }

function date(value: number) {
  const time = new Date(value)
  const pad = (n: number) => String(n).padStart(2, '0')
  return (
    pad(time.getMonth() + 1) + '/' + pad(time.getDate()) + ' ' + pad(time.getHours()) + ':' + pad(time.getMinutes())
  )
}

function Name({ node }: { node: BranchNode }) {
  return (
    <span className="branch-name">
      <b>{role[node.role]}</b>
      <code>{node.model?.split('/').at(-1)?.split(':').at(-1)}</code>
    </span>
  )
}

type OpenMenu = (entry: Vertex, x: number, y: number) => void

function Card({
  entry,
  topicId,
  live,
  selected,
  width,
  onClick,
  onMenu
}: {
  entry: Vertex
  topicId: string
  live?: Message
  selected: boolean
  width: number
  onClick: () => void
  onMenu: OpenMenu
}) {
  const { node } = entry
  const [anchor, setAnchor] = useState<DOMRect>()
  const [message, setMessage] = useState<Message>()
  const [error, setError] = useState('')
  const timer = useRef<number>(0)
  const clear = () => window.clearTimeout(timer.current)
  useEffect(() => clear, [])
  useEffect(() => {
    if (!anchor) return
    let cancelled = false
    invoke<Message[]>('search_preview', { topicId, messageId: node.id, single: true }).then(
      ([value]) => {
        if (!cancelled) setMessage(value)
      },
      (reason) => {
        if (!cancelled) setError(String(reason))
      }
    )
    return () => {
      cancelled = true
    }
  }, [anchor, node.id, topicId])
  function close() {
    clear()
    setAnchor(undefined)
    setMessage(undefined)
    setError('')
  }
  const leave = () => {
    clear()
    timer.current = window.setTimeout(close, 120)
  }
  const part = live?.segments.find((segment) => segment.kind === 'text')
  const text = part?.text.slice(0, 50) || node.preview || '-'
  const status = live?.status ?? node.status
  const label = node.awaitingInput ? '待输入' : labels[status]
  const preview = live?.segments.length ? live : message

  return (
    <>
      <button
        type="button"
        className="branch-node"
        data-active={selected}
        data-current={entry.current}
        data-role={node.role}
        aria-current={selected || undefined}
        aria-label={role[node.role] + ' ' + text + ' ' + label}
        data-awaiting={node.awaitingInput}
        aria-keyshortcuts="Shift+F10"
        style={{ left: entry.x, top: entry.y, width }}
        onClick={() => {
          close()
          onClick()
        }}
        onContextMenu={(event) => {
          event.preventDefault()
          close()
          onMenu(entry, event.clientX, event.clientY)
        }}
        onKeyDown={(event) => {
          if (event.key !== 'ContextMenu' && !(event.shiftKey && event.key === 'F10')) return
          event.preventDefault()
          close()
          const bounds = event.currentTarget.getBoundingClientRect()
          onMenu(entry, bounds.left, bounds.bottom)
        }}
        onMouseEnter={(event) => {
          if (node.awaitingInput) return
          clear()
          const button = event.currentTarget
          if (!anchor) timer.current = window.setTimeout(() => setAnchor(button.getBoundingClientRect()), 300)
        }}
        onMouseLeave={leave}>
        <Name node={node} />
        <span className="branch-text">{text}</span>
        <span className="branch-meta" data-status={node.awaitingInput ? 'awaiting' : status}>
          {label}
          <time>{date(node.createdAt)}</time>
        </span>
      </button>
      {anchor &&
        createPortal(
          <div
            className="branch-hover"
            onMouseEnter={clear}
            onMouseLeave={leave}
            style={{
              left: anchor.right + 400 < innerWidth ? anchor.right + 10 : Math.max(8, anchor.left - 394),
              top: Math.max(innerHeight * 0.3 + 8, Math.min(innerHeight * 0.7 - 8, anchor.top + anchor.height / 2))
            }}>
            <header>
              <Name node={node} />
              <span>
                {labels[status]}
                <br />
                {date(node.createdAt)}
              </span>
            </header>
            {error ? (
              <div role="alert">{error}</div>
            ) : preview ? (
              <>
                <MessageParts message={preview} runnable={false} />
                {preview.error && <div className="msg-error">{preview.error}</div>}
              </>
            ) : (
              '加载中…'
            )}
          </div>,
          document.body
        )}
    </>
  )
}

function edge({ x, y, parent }: Vertex, width: number) {
  const a = parent!.x + width / 2
  const b = x + width / 2
  const mid = y - (row - height) / 2
  return 'M' + a + ' ' + (y - row + height) + 'V' + mid + 'H' + b + 'V' + (y - 2)
}

interface Camera {
  x: number
  y: number
  zoom: number
}

export function BranchMap({
  tree,
  topicId,
  live,
  onSelect,
  onMenu
}: {
  tree: Tree
  topicId: string
  live?: Message[]
  onSelect: (entry: Vertex) => void
  onMenu: OpenMenu
}) {
  const map = useRef<HTMLDivElement>(null)
  const [{ w, h }, setSize] = useState({ w: 0, h: 0 })
  const { width } = tree
  const [camera, setCamera] = useState<Camera>({ x: 0, y: 0, zoom: 0.85 })
  const { x, y, zoom } = camera
  const pan = (dx: number, dy: number) => setCamera((c) => ({ ...c, x: c.x + dx / c.zoom, y: c.y + dy / c.zoom }))
  const scale = (factor: number) => setCamera((c) => ({ ...c, zoom: clampZoom(c.zoom * factor) }))

  useLayoutEffect(() => {
    setCamera(frameTree(tree, w, h))
  }, [tree.active?.node.id, tree.right, tree.bottom, w, h])

  useLayoutEffect(() => {
    const area = map.current!
    const resize = () => setSize({ w: area.clientWidth, h: area.clientHeight })
    const observer = new ResizeObserver(resize)
    resize()
    observer.observe(area)
    const wheel = (event: WheelEvent) => {
      event.preventDefault()
      if (event.ctrlKey) scale(Math.exp(-event.deltaY / 100))
      else pan(event.deltaX / 2, event.deltaY / 2)
    }
    area.addEventListener('wheel', wheel, { passive: false })
    return () => {
      observer.disconnect()
      area.removeEventListener('wheel', wheel)
    }
  }, [])

  const left = x - w / zoom / 2
  const top = y - h / zoom / 2
  const right = x + w / zoom / 2
  const bottom = y + h / zoom / 2
  const shown = tree.levels.slice(Math.max(0, Math.floor(top / row)), Math.max(0, Math.ceil(bottom / row) + 1)).flat()
  const cards = shown.filter((v) => v.x + width >= left && v.x <= right && v.y + height >= top && v.y <= bottom)
  const edges = shown.filter((v) => v.parent)
  const overview = useMemo(() => {
    const paths = { user: '', assistant: '' }
    for (const level of tree.levels)
      for (const v of level) {
        paths[v.node.role] += 'M' + v.x + ' ' + v.y + 'h' + width + 'v' + height + 'h-' + width + 'Z'
      }
    return paths
  }, [tree])
  const l = Math.min(left, 0)
  const t = Math.min(top, 0)
  const r = Math.max(right, tree.right)
  const b = Math.max(bottom, tree.bottom)
  const padding = Math.max((r - l) / 200, (b - t) / 150) * 5
  function moveTo(event: PointerEvent<SVGSVGElement>) {
    const transform = event.currentTarget.getScreenCTM()
    if (!transform) return
    const p = new DOMPoint(event.clientX, event.clientY).matrixTransform(transform.inverse())
    setCamera({ x: p.x, y: p.y, zoom })
  }
  return (
    <div className="branch-map" data-compact={width < 220} ref={map}>
      <div
        className="branch-canvas"
        role="group"
        aria-label="分支图"
        tabIndex={0}
        onPointerDown={(event) => {
          if (event.button === 0 && !(event.target as Element).closest('button')) {
            event.currentTarget.setPointerCapture(event.pointerId)
          }
        }}
        onPointerMove={(event) => {
          if (event.currentTarget.hasPointerCapture(event.pointerId)) pan(-event.movementX, -event.movementY)
        }}
        onKeyDown={(event) => {
          const delta = { ArrowUp: [0, -80], ArrowDown: [0, 80], ArrowLeft: [-80, 0], ArrowRight: [80, 0] }[event.key]
          if (delta) {
            event.preventDefault()
            pan(delta[0], delta[1])
          }
        }}>
        <div
          className="branch-plane"
          style={{ transform: 'translate(' + -left * zoom + 'px,' + -top * zoom + 'px) scale(' + zoom + ')' }}>
          <svg aria-hidden="true" width="1" height="1" overflow="visible">
            <defs>
              {['current', 'other'].map((id) => (
                <marker key={id} id={'branch-' + id} orient="auto" markerWidth="8" markerHeight="8" refX="7" refY="4">
                  <path
                    d="M1 0 L7 4 L1 8 Z"
                    fill={id === 'current' ? 'var(--success)' : 'var(--foreground-tertiary)'}
                  />
                </marker>
              ))}
            </defs>
            {edges.map((v) => (
              <path
                key={v.node.id}
                d={edge(v, width)}
                data-current={v.current}
                markerEnd={v.current ? 'url(#branch-current)' : 'url(#branch-other)'}
              />
            ))}
          </svg>
          {cards.map((v) => (
            <Card
              key={v.node.id}
              entry={v}
              width={width}
              topicId={topicId}
              selected={v === tree.active}
              live={live?.find((m) => m.id === v.node.id)}
              onClick={() => onSelect(v)}
              onMenu={onMenu}
            />
          ))}
        </div>
      </div>
      <div className="branch-legend" aria-hidden="true">
        <span>用户</span>
        <span>助手</span>
        <span>当前</span>
        <span>已禁用</span>
      </div>
      <div className="branch-controls">
        <IconButton label="放大" disabled={zoom >= 1.4} onClick={() => scale(1.2)}>
          <Plus size={17} />
        </IconButton>
        <IconButton label="缩小" disabled={zoom <= 0.08} onClick={() => scale(1 / 1.2)}>
          <Minus size={17} />
        </IconButton>
        <IconButton label="适应视图" onClick={() => setCamera(frameTree(tree, w, h, true))}>
          <Scan size={15} />
        </IconButton>
      </div>
      <svg
        className="branch-mini"
        aria-label="分支缩略图"
        viewBox={[l - padding, t - padding, r - l + 2 * padding, b - t + 2 * padding].join(' ')}
        onPointerDown={(event) => {
          event.currentTarget.setPointerCapture(event.pointerId)
          moveTo(event)
        }}
        onPointerMove={(event) => {
          if (event.currentTarget.hasPointerCapture(event.pointerId)) moveTo(event)
        }}>
        <path d={overview.user} fill="var(--success)" />
        <path d={overview.assistant} fill="var(--info)" />
        <path
          fillRule="evenodd"
          fill="var(--background)"
          opacity=".72"
          d={
            'M' +
            l +
            ' ' +
            t +
            'H' +
            r +
            'V' +
            b +
            'H' +
            l +
            'ZM' +
            left +
            ' ' +
            top +
            'H' +
            right +
            'V' +
            bottom +
            'H' +
            left +
            'Z'
          }
        />
      </svg>
    </div>
  )
}
