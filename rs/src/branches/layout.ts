import type { Message } from '../types'

export interface BranchNode extends Pick<
  Message,
  'id' | 'parentId' | 'role' | 'status' | 'createdAt' | 'awaitingInput'
> {
  model: string | null
  preview: string
}

export const height = 112
export const row = height + 96

export interface Vertex {
  node: BranchNode
  parent?: Vertex
  children: Vertex[]
  x: number
  y: number
  current: boolean
}

export function layout(nodes: BranchNode[], activeId: string | null, docked = false) {
  const vertices = new Map<string, Vertex>()
  const roots: Vertex[] = []
  const levels: Vertex[][] = []
  for (const node of nodes) {
    const parent = node.parentId ? vertices.get(node.parentId) : undefined
    const level = parent ? parent.y / row + 1 : 0
    const entry: Vertex = { node, parent, children: [], x: 0, y: level * row, current: false }
    vertices.set(node.id, entry)
    if (parent) parent.children.push(entry)
    else roots.push(entry)
    levels[level] ??= []
    levels[level].push(entry)
  }

  // Assign whole subtrees to consecutive columns, without recursing through long conversations.
  const stack = roots.reverse()
  let leaves = 0
  while (stack.length) {
    const entry = stack.pop()!
    if (!entry.children.length) entry.x = leaves++
    for (let i = entry.children.length - 1; i >= 0; i--) stack.push(entry.children[i])
  }
  // In a docked panel keep two siblings readable at the same text scale as a single answer.
  const compact = docked && leaves > 1
  const width = compact ? 144 : 220
  const column = width + (compact ? 16 : 56)
  for (let i = levels.length - 1; i >= 0; i--) {
    for (const entry of levels[i]) {
      const children = entry.children
      entry.x = children.length ? (children[0].x + children.at(-1)!.x) / 2 : entry.x * column
    }
  }
  const active = activeId ? vertices.get(activeId) : undefined
  for (let cursor = active; cursor; cursor = cursor.parent) cursor.current = true
  return {
    levels,
    active,
    width,
    count: leaves > 1 ? leaves : 0,
    right: Math.max(0, leaves - 1) * column + width,
    bottom: Math.max(0, levels.length - 1) * row + height
  }
}

export type Tree = ReturnType<typeof layout>

// Keep the confirmation bound to the exact messages shown before the database rechecks the tree.
export function deletionPlan(tree: Tree, entry: Vertex) {
  if (entry.node.awaitingInput) return { rangeIds: [entry.node.id], awaitingInputOnly: true, pending: false }
  let cursor = entry
  while (cursor.children.length === 1) cursor = cursor.children[0]
  if (cursor.children.length) return
  const rangeIds: string[] = []
  let pending = false
  while (true) {
    const { id, status } = cursor.node
    rangeIds.push(id)
    if (status === 'streaming' || status === 'running' || status === 'approval') pending = true
    if ((cursor.parent?.children ?? tree.levels[0]).length > 1) return { rangeIds, awaitingInputOnly: false, pending }
    if (!cursor.parent) return
    cursor = cursor.parent
  }
}

export const clampZoom = (zoom: number) => Math.max(0.08, Math.min(1.4, zoom))

export function frameTree(tree: Tree, w: number, h: number, fit = false) {
  const target = tree.active ?? tree.levels[0][0]
  // Leave the legend and the minimap outside the useful area even at the minimum window height.
  const top = 48
  const bottom = h - Math.min(152, h / 4) - 24
  const available = Math.min((w - 20) / tree.right, (bottom - top) / (tree.bottom + 6))
  if (fit) {
    const zoom = clampZoom(available)
    return { x: tree.right / 2, y: tree.bottom / 2 + (h - top - bottom) / (2 * zoom), zoom }
  }
  const zoom = available >= 0.5 ? Math.min(0.85, available) : 0.85
  const span = (w - 20) / (2 * zoom)
  const x = target.x + tree.width / 2
  const y = target.y + height / 2
  return {
    x: tree.right > span * 2 ? x : Math.max(tree.right - span, Math.min(x, span)),
    y: available < zoom ? y : Math.max(tree.bottom + 6 - (bottom - h / 2) / zoom, Math.min(y, (h / 2 - top) / zoom)),
    zoom
  }
}
