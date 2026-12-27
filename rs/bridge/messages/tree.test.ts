// @vitest-environment jsdom
import { expect, test } from 'vitest'

import { branchRange, treeResponse, type RawNode } from './tree'

function node(id: string, parentId: string | null, groupId: string | null = null): RawNode {
  return {
    id,
    parentId,
    groupId,
    role: id.startsWith('q') ? 'user' : 'assistant',
    preview: id,
    model: null,
    status: 'complete',
    createdAt: 1700000000000
  }
}

test('首轮编辑共享虚拟根，回答位于各自的问题下，删除只覆盖对应独占路径', () => {
  const tree = {
    activeNodeId: 'answer',
    nodes: [node('q', null, 'a'), node('q-edit', null, 'a'), node('answer', 'q'), node('answer-edit', 'q-edit')]
  }
  const output = treeResponse('default', tree)
  expect(output.siblingsGroups[0].parentId).toBe(output.rootId)
  expect(output.siblingsGroups[0].nodes.map((n) => n.id)).toEqual(['q', 'q-edit'])
  expect(output.nodes.map((n) => n.parentId)).toEqual(['q', 'q-edit'])
  expect(branchRange(tree, 'q-edit').rangeIds).toEqual(['answer-edit', 'q-edit'])
  tree.nodes[3].status = 'approval'
  expect(() => branchRange(tree, 'q-edit')).toThrow(/先停止/)
})

test('共享路径及唯一分支均不可整段删除，已预留空位可单独删除', () => {
  const tree = { activeNodeId: 'a', nodes: [node('q', null), node('a', 'q')] }
  expect(() => branchRange(tree, 'a')).toThrow(/唯一/)
  tree.nodes.push({ ...node('q-blank', 'a'), awaitingInput: true }, node('q-next', 'a'))
  expect(() => branchRange(tree, 'q')).toThrow(/单条/)
  expect(branchRange(tree, 'q-blank')).toEqual({ rangeIds: ['q-blank'], awaitingInputOnly: true })
  expect(treeResponse('t', tree).nodes.find((n) => n.id === 'q-blank')?.isAwaitingInput).toBe(true)
})

test('超长对话仍返回完整当前路径和首个离线分支，避免递归栈溢出', () => {
  const nodes = Array.from({ length: 10010 }, (_, i) => node('q' + i, i ? 'q' + (i - 1) : null))
  nodes.push(node('x', 'q10007'), node('y', 'x'))
  const result = treeResponse('t', { nodes, activeNodeId: 'q10009' })
  expect(result.nodes).toHaveLength(10011)
  expect(result.nodes.find((n) => n.id === 'x')?.hasChildren).toBe(true)
  expect(result.nodes.some((n) => n.id === 'y')).toBe(false)
})
