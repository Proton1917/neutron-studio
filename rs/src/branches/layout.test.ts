import { expect, it } from 'vitest'

import { type BranchNode, deletionPlan, frameTree, layout } from './layout'

function node(id: string, parentId: string | null): BranchNode {
  return {
    id,
    parentId,
    role: id.startsWith('q') ? 'user' : 'assistant',
    model: null,
    status: 'complete',
    createdAt: 0,
    preview: id
  }
}

it('keeps interleaved edits and regenerations under their actual parents and highlights just the selected chain', () => {
  const tree = layout(
    [
      node('q', null),
      node('a', 'q'),
      node('b', 'q'),
      node('q2', 'b'),
      node('c', 'q2'),
      node('q3', 'a'),
      node('d', 'q3'),
      node('e', 'q3'),
      node('q4', null),
      node('f', 'q4')
    ],
    'e'
  )
  expect(tree.count).toBe(4)
  expect(
    tree.levels
      .flat()
      .filter((v) => v.current)
      .map((v) => v.node.id)
  ).toEqual(['q', 'a', 'q3', 'e'])
  const siblings = tree.levels[3].toSorted((a, b) => a.x - b.x)
  expect(siblings.map((v) => v.node.id)).toEqual(['d', 'e', 'c'])
  for (let i = 1; i < siblings.length; i++) expect(siblings[i].x - siblings[i - 1].x).toBeGreaterThanOrEqual(tree.width)
})

it('remains navigable for a 10,000 turn linear topic without creating fictitious branches', () => {
  const chain = Array.from({ length: 10_000 }, (_, i) => [
    node('q' + i, i ? 'a' + (i - 1) : null),
    node('a' + i, 'q' + i)
  ]).flat()
  const tree = layout(chain, 'a9999')
  expect(tree.levels).toHaveLength(20_000)
  expect(tree.levels[0][0].current).toBe(true)
  expect(tree.active?.node.id).toBe('a9999')
  expect(tree.count).toBe(0)
  expect(tree.right).toBe(tree.width)
  expect(deletionPlan(tree, tree.active!)).toBeUndefined()
})

it('plans only the exclusive suffix and disables removal if a descendant is still running', () => {
  const tree = layout(
    [
      node('q', null),
      node('a', 'q'),
      node('b', 'q'),
      node('q2', 'a'),
      node('c', 'q2'),
      node('q-edit', null),
      node('d', 'q-edit')
    ],
    'b'
  )
  expect(deletionPlan(tree, tree.levels[0][0])).toBeUndefined()
  expect(deletionPlan(tree, tree.levels[0][1])?.rangeIds).toEqual(['d', 'q-edit'])
  expect(deletionPlan(tree, tree.levels[2][0])?.rangeIds).toEqual(['c', 'q2', 'a'])
  tree.levels[3][0].node.status = 'approval'
  expect(deletionPlan(tree, tree.levels[1][0])?.pending).toBe(true)
})

it('deleting the last empty reservation never extends to its parent answer', () => {
  const tree = layout([node('q', null), node('a', 'q'), { ...node('q2', 'a'), awaitingInput: true }], 'q2')
  expect(deletionPlan(tree, tree.active!)).toEqual({ rangeIds: ['q2'], awaitingInputOnly: true, pending: false })
  expect(deletionPlan(tree, tree.levels[1][0])).toBeUndefined()
})

it('keeps both answers and the shared question in view after selecting either sibling', () => {
  for (const selected of ['a', 'b']) {
    const tree = layout([node('q', null), node('a', 'q'), node('b', 'q')], selected, true)
    const { x, zoom } = frameTree(tree, 279, 652)
    for (const card of tree.levels.flat()) {
      const left = (card.x - x) * zoom + 279 / 2
      expect(left).toBeGreaterThanOrEqual(9)
      expect(left + tree.width * zoom).toBeLessThanOrEqual(270)
    }
    expect(tree.active?.node.id).toBe(selected)
    expect(tree.count).toBe(2)
    for (const fit of [true, false]) {
      const view = frameTree(tree, 279, 352, fit)
      expect(176 - view.y * view.zoom).toBeGreaterThanOrEqual(47)
      expect(176 + (tree.bottom + 6 - view.y) * view.zoom).toBeLessThan(249)
    }
  }
})
