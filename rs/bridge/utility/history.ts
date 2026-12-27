import { v7 } from 'uuid'

import { DataApiErrorFactory } from '@shared/data/api/errors'
import {
  CreateTranslateHistorySchema,
  CreateTranslateLanguageSchema,
  TranslateHistoryQuerySchema,
  UpdateTranslateHistorySchema,
  UpdateTranslateLanguageSchema
} from '@shared/data/api/schemas/translate'
import type { DataRequest } from '@shared/data/api/types'
import { BUILTIN_TRANSLATE_LANGUAGES } from '@shared/data/presets/translateLanguages'
import type { TranslateHistory, TranslateLanguage } from '@shared/data/types/translate'

import type { Bridge } from '../contract'
import { list, patch, read, remove, write } from '../records'

// A language deletion and all affected history references share one SQLite transaction.
const scope = 'translate'
const catalog = 'languages'

async function languages() {
  const rows = await read<TranslateLanguage[]>(scope, catalog)
  if (rows) return rows
  const now = new Date().toISOString()
  const initial = BUILTIN_TRANSLATE_LANGUAGES.map((lang) => ({ ...lang, createdAt: now, updatedAt: now }))
  await write(scope, catalog, initial)
  return initial
}

async function histories() {
  const rows = await list<TranslateHistory | TranslateLanguage[]>(scope)
  return Object.values(rows).filter((value): value is TranslateHistory => !Array.isArray(value))
}

function requireLanguage(rows: TranslateLanguage[], code: string) {
  const language = rows.find((lang) => lang.langCode === code)
  if (!language) throw DataApiErrorFactory.notFound('TranslateLanguage', code)
  return language
}

export async function findLanguage(code: string) {
  return requireLanguage(await languages(), code)
}

async function languageRequest(bridge: Bridge, { method, body }: DataRequest, code?: string) {
  const rows = await languages()
  const row = code ? requireLanguage(rows, code) : undefined
  if (method === 'GET') return row ?? rows
  const now = new Date().toISOString()
  const changes: Record<string, unknown> = { [catalog]: rows }
  let result: TranslateLanguage | undefined
  if (method === 'POST' && !row) {
    const dto = CreateTranslateLanguageSchema.parse(body)
    if (rows.some((language) => language.langCode === dto.langCode)) throw new Error('此语言代码已存在')
    result = { ...dto, createdAt: now, updatedAt: now }
    rows.push(result)
  } else if (method === 'PATCH' && row) {
    const dto = UpdateTranslateLanguageSchema.parse(body)
    if (!Object.keys(dto).length) return row
    result = Object.assign(row, dto, { updatedAt: now })
  } else if (method === 'DELETE' && row) {
    changes[catalog] = rows.filter((lang) => lang !== row)
    for (const item of await histories()) {
      if (item.sourceLanguage !== code && item.targetLanguage !== code) continue
      if (item.sourceLanguage === code) item.sourceLanguage = null
      if (item.targetLanguage === code) item.targetLanguage = null
      changes[item.id] = item
    }
  } else throw new Error('无效的翻译语言操作')
  await patch(scope, changes)
  bridge.changed([{ endpoint: '/translate/languages', kind: 'membership' }])
  if (method === 'DELETE') bridge.changed([{ endpoint: '/translate/histories', kind: 'projection' }])
  return result
}

async function page(params: DataRequest['params']) {
  const { limit, cursor, search, star } = TranslateHistoryQuerySchema.parse(params ?? {})
  const needle = search?.toLowerCase()
  const matches = (await histories()).filter(
    (row) =>
      (star === undefined || row.star === star) &&
      (!needle || row.sourceText.toLowerCase().includes(needle) || row.targetText.toLowerCase().includes(needle))
  )
  const boundary = cursor?.match(/^(\d+):(.+)$/)
  const time = Number(boundary?.[1])
  const rows = matches
    .filter(
      (row) =>
        !boundary || Date.parse(row.createdAt) < time || (Date.parse(row.createdAt) === time && row.id > boundary[2])
    )
    .sort((a, b) => b.createdAt.localeCompare(a.createdAt) || a.id.localeCompare(b.id))
  const items = rows.slice(0, limit)
  const last = items.at(-1)
  return {
    items,
    total: matches.length,
    nextCursor: last && rows.length > limit ? Date.parse(last.createdAt) + ':' + last.id : undefined
  }
}

async function save(row: TranslateHistory) {
  const rows = await languages()
  if (row.sourceLanguage) requireLanguage(rows, row.sourceLanguage)
  if (row.targetLanguage) requireLanguage(rows, row.targetLanguage)
  await write(scope, row.id, row)
  return row
}

async function historyRequest({ method, body, params }: DataRequest, id?: string) {
  const now = new Date().toISOString()
  if (!id) {
    if (method === 'GET') return page(params)
    if (method === 'POST') {
      const dto = CreateTranslateHistorySchema.parse(body)
      return save({ ...dto, id: v7(), kind: 'text', star: false, createdAt: now, updatedAt: now })
    }
    if (method === 'DELETE')
      return patch(
        scope,
        {},
        (await histories()).map((row) => row.id)
      )
  } else {
    const current = await read<TranslateHistory>(scope, id)
    if (!current || current.id !== id) throw DataApiErrorFactory.notFound('TranslateHistory', id)
    if (method === 'GET') return current
    if (method === 'DELETE') return remove(scope, id)
    if (method === 'PATCH') {
      const dto = UpdateTranslateHistorySchema.parse(body)
      if (!Object.keys(dto).length) return current
      if (current.kind === 'file' && Object.keys(dto).some((key) => key !== 'star'))
        throw new Error('文件翻译记录只可修改收藏状态')
      return save({ ...current, ...dto, updatedAt: now })
    }
  }
  throw new Error('无效的翻译历史操作')
}

export function installHistory(bridge: Bridge) {
  // Automatic source-language backfill can arrive during a star toggle.
  let queue = Promise.resolve()
  bridge.data(/^\/translate\/(languages|histories)(?:\/([^/]+))?$/, (req, [, area, key]) => {
    const result = queue.then(async () => {
      if (area === 'languages') return languageRequest(bridge, req, key)
      const value = await historyRequest(req, key)
      if (req.method !== 'GET') bridge.changed([{ endpoint: '/translate/histories', kind: 'membership' }])
      return value
    })
    queue = result.then(
      () => {},
      () => {}
    )
    return result
  })
}
