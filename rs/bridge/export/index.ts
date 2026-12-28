import { invoke } from '@tauri-apps/api/core'

import type { InputFor, OutputFor } from '@shared/ipc/types'
import type { ExternalOpenTarget, ExternalOpenTargetResult } from '@shared/types/externalApp'

import type { Bridge } from '../contract'
import { openFile, saveFile } from '../files'
import { encode, lookup, prepare } from '../files/registry'

function action<T = void>(input: Record<string, unknown>) {
  return invoke<T>('export_action', { input })
}

export function writeMarkdownExport(path: string, bytes: Uint8Array) {
  return action({ action: 'writeMarkdown', path, data: encode(bytes) })
}

export function makeAssets(path: string) {
  return action({ action: 'makeAssets', path })
}

type Target = InputFor<'external_app.target.list'>
async function targets({ targetPath: path, pathKind }: Target): Promise<ExternalOpenTargetResult> {
  const directory = pathKind === 'directory'
  const file = lookup(path)
  if (file && directory) throw new Error('不能把附件作为文件夹打开。')
  const items = await action<ExternalOpenTarget[]>(
    file ? { action: 'attachmentTargets', mime: file.mime } : { action: 'target', path, directory }
  )
  return { pathKind, recommendedTargetId: items[0].id, targets: items }
}

async function open({ targetPath: path, pathKind, targetId }: InputFor<'external_app.target.open'>) {
  const file = lookup(path)
  if (file) {
    if (pathKind !== 'file') throw new Error('不能把附件作为文件夹打开。')
    if (targetId === 'system_default' || targetId === 'file_manager') return openFile(path, targetId === 'file_manager')
    if (!targetId.startsWith('native:')) throw new Error('此打开方式不可用。')
    const { attachment } = await prepare(file)
    return action({ action: 'openAttachment', file: attachment, target: targetId })
  }
  return action({ action: 'target', path, directory: pathKind === 'directory', open: targetId })
}

function title(input: string, suffix: string) {
  const clean =
    input
      .replace(/[<>:"/\\|?*#^[\]]/g, '')
      .trim()
      .replace(/^\.+/, '')
      .trim() || 'Untitled'
  let name = ''
  const encoder = new TextEncoder()
  for (const char of clean) {
    if (encoder.encode(name + char + suffix).length > 255) break
    if (char.charCodeAt(0) >= 32) name += char
  }
  return (name || 'Untitled') + suffix
}

type VaultFile = OutputFor<'export.obsidian.get_files'>[number]
type Note = { vault: string; title: string; destination?: VaultFile; content: string; processingMethod: string }
function saveNote({ vault, title: name, destination, content, processingMethod }: Note) {
  if (!name.trim()) throw new Error('请填写笔记标题。')
  const path =
    destination?.type === 'markdown'
      ? destination.path
      : [destination?.path, title(name, '.md')].filter(Boolean).join('/')
  return action({ action: 'writeNote', name: vault, path, content, method: processingMethod })
}

export function install(bridge: Bridge) {
  bridge.rpc('external_app.target.list', targets)
  bridge.rpc('external_app.target.open', open)
  bridge.rpc('export.word.from_markdown', async ({ markdown, fileName }: InputFor<'export.word.from_markdown'>) => {
    const { wordDocument } = await import('./word')
    const data = await wordDocument(markdown)
    return Boolean(await saveFile(title(fileName.replace(/\.docx$/i, ''), '.docx'), data))
  })
  bridge.rpc('export.obsidian.get_vaults', () => action({ action: 'vaults' }))
  bridge.rpc('export.obsidian.get_files', ({ vaultName }) => action({ action: 'vaultFiles', name: vaultName }))
  bridge.handle('export:choose-markdown', () => action<string | null>({ action: 'chooseMarkdown' }))
  bridge.handle('export:forget-markdown', () => action({ action: 'forgetMarkdown' }))
  bridge.handle('export:forget-vault', (name: string) => action({ action: 'forgetVault', name }))
  bridge.handle('export:choose-vault', () => action({ action: 'chooseVault' }))
  bridge.handle('export:obsidian', saveNote)
}
