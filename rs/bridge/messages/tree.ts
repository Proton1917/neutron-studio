import {
  TREE_OFF_PATH_DEPTH_LIMIT,
  type SiblingsGroup,
  type TreeNode,
  type TreeResponse
} from '@shared/data/types/message'

import type { Message as RustMessage } from '../../src/types'
import { rootId, toGroupId, toStatus } from '../projection'

export interface RawNode extends Pick<
  RustMessage,
  'id' | 'role' | 'parentId' | 'status' | 'createdAt' | 'awaitingInput' | 'contextBoundary' | 'groupId'
> {
  preview: string
  model: string | null
}

export interface RawTree {
  activeNodeId: string | null
  nodes: RawNode[]
}

function indexTree({ nodes }: RawTree) {
  const children = new Map<string | null, RawNode[]>()
  for (const node of nodes) {
    const siblings = children.get(node.parentId)
    if (siblings) siblings.push(node)
    else children.set(node.parentId, [node])
  }
  return { children, byId: new Map(nodes.map((node) => [node.id, node])) }
}

export function treeResponse(topicId: string, tree: RawTree): TreeResponse {
  const root = rootId(topicId)
  const { children, byId } = indexTree(tree)
  const active = new Set<string>()
  for (let id = tree.activeNodeId; id; id = byId.get(id)?.parentId ?? null) active.add(id)

  const nodes: TreeNode[] = []
  const groups = new Map<string, SiblingsGroup>()
  const stack = (children.get(null) ?? []).map((node) => ({ node, depth: 0 })).reverse()
  while (stack.length) {
    const { node, depth } = stack.pop()!
    const parentId = node.parentId ?? root
    if (depth >= TREE_OFF_PATH_DEPTH_LIMIT && !active.has(node.id) && !active.has(parentId)) continue
    const next = children.get(node.id) ?? []
    const entry: Omit<TreeNode, 'parentId'> = {
      id: node.id,
      role: node.role,
      status: toStatus(node.status),
      createdAt: new Date(node.createdAt).toISOString(),
      ...(node.contextBoundary && { isContextBoundary: true }),
      ...(node.awaitingInput && { isAwaitingInput: true }),
      preview: node.preview,
      modelId: node.model,
      hasChildren: !!next.length
    }
    const siblingsGroupId = toGroupId(node.groupId)
    if (siblingsGroupId) {
      const key = parentId + ':' + siblingsGroupId
      const previous = groups.get(key)
      if (previous) previous.nodes.push(entry)
      else groups.set(key, { siblingsGroupId, parentId, nodes: [entry] })
    } else nodes.push({ ...entry, parentId })
    for (let i = next.length - 1; i >= 0; i--) stack.push({ node: next[i], depth: depth + 1 })
  }
  const siblingsGroups: SiblingsGroup[] = []
  for (const group of groups.values()) {
    if (group.nodes.length === 1) nodes.push({ parentId: group.parentId, ...group.nodes[0] })
    else siblingsGroups.push(group)
  }
  return { nodes, siblingsGroups, activeNodeId: tree.activeNodeId, rootId: root }
}

// The write transaction verifies these ids again. Never cascade from the clicked node.
export function branchRange(tree: RawTree, id: string) {
  const { children, byId } = indexTree(tree)
  let current = byId.get(id)
  if (!current) throw new Error('找不到指定分支')
  if (current.awaitingInput) return { awaitingInputOnly: true, rangeIds: [current.id] }
  while (children.has(current.id)) {
    const next: RawNode[] = children.get(current.id)!
    if (next.length !== 1) throw new Error('请选择单条分支')
    current = next[0]
  }
  const rangeIds: string[] = []
  while (current) {
    if (toStatus(current.status) === 'pending') throw new Error('请先停止生成再删除')
    rangeIds.push(current.id)
    if (children.get(current.parentId)!.length > 1) return { awaitingInputOnly: false, rangeIds }
    current = current.parentId ? byId.get(current.parentId) : undefined
  }
  throw new Error('无法删除唯一的对话路径')
}
