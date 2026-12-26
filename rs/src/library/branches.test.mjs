import { deepStrictEqual, strictEqual } from 'node:assert'

import { test } from 'vitest'

import { projectBranch } from './branches.ts'

const tree = [
  { id: 'question', parentId: null },
  { id: 'original', parentId: 'question' },
  { id: 'next', parentId: 'original' },
  { id: 'continued', parentId: 'next' },
  { id: 'revision', parentId: null },
  { id: 'revised-answer', parentId: 'revision' },
  { id: 'regenerated', parentId: 'question' }
]

test('编辑和重新生成后仍能查看原回答及其后续消息', () => {
  const path = (id) => projectBranch(tree, id).map((row) => row.message.id)
  deepStrictEqual(path('continued'), ['question', 'original', 'next', 'continued'])
  deepStrictEqual(path('revised-answer'), ['revision', 'revised-answer'])
  deepStrictEqual(path('regenerated'), ['question', 'regenerated'])
})

test('切换同级问题或回答不混入其他分支的内容', () => {
  const groups = projectBranch(tree, 'regenerated').map((row) => row.siblings.map((message) => message.id))
  deepStrictEqual(groups, [
    ['question', 'revision'],
    ['original', 'regenerated']
  ])
})

test('重开长话题时可定位到保留的历史分支', () => {
  const history = Array.from({ length: 20000 }, (_, i) => ({ id: String(i), parentId: i ? String(i - 1) : null }))
  const branch = projectBranch(history, '17500')
  strictEqual(branch.length, 17501)
  strictEqual(branch.at(-1).message.id, '17500')
})
