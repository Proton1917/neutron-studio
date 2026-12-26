import type { Message } from '../types'

export interface BranchRow {
  message: Message
  siblings: Message[]
}

/** Input is one topic, in insertion order. The same sibling order is used after reopening. */
export function projectBranch(messages: readonly Message[], leafId?: string | null): BranchRow[] {
  const rows = new Map<string, BranchRow>()
  const children = new Map<string | null, Message[]>()
  for (const message of messages) {
    const parent = message.parentId ?? null
    const siblings = children.get(parent) ?? []
    siblings.push(message)
    children.set(parent, siblings)
    rows.set(message.id, { message, siblings })
  }

  const branch: BranchRow[] = []
  let cursor = leafId ?? messages.at(-1)?.id
  while (cursor) {
    const row = rows.get(cursor)
    if (!row) break
    branch.push(row)
    rows.delete(cursor)
    cursor = row.message.parentId ?? undefined
  }
  return branch.reverse()
}
