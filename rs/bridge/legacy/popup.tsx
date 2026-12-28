import { invoke } from '@tauri-apps/api/core'
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { ConfirmDialog, Dialog, DialogContent, DialogHeader, DialogTitle } from '@cherrystudio/ui'
import { ipcApi } from '@renderer/ipc'
import { createPopup, type PopupInjectedProps } from '@renderer/services/popup'
import { toast } from '@renderer/services/toast'

import { Legacy, type ImportSelection } from '../../src/legacy/Legacy'
import type { Bridge } from '../contract'
import { readCatalog, serialized } from '../library/state'
import { getDefaultModelId } from '../providers/state'

type LegacyProps = { returnTo: Element | null; bridge: Bridge }
export type ImportResult = {
  topicId: string | null
  assistantId: string | null
  imported: number
  existing: number
  messages: number
  attachments: number
  missingAttachments: number
  wal: boolean
}

export function refreshLibrary(bridge: Bridge, { topicId }: ImportResult) {
  // Batch imports return one destination, not the complete set of changed IDs.
  bridge.changed([
    { endpoint: '/assistants', kind: 'membership' },
    { endpoint: '/assistants/:id/stats' },
    { endpoint: '/assistants/:id/artifacts', kind: 'membership' },
    { endpoint: '/groups', kind: 'membership' },
    { endpoint: '/pins', kind: 'membership' },
    { endpoint: '/tags', kind: 'membership' },
    { endpoint: '/tags/entities/:entityType/:entityId', kind: 'membership' },
    { endpoint: '/topics', kind: 'membership' },
    { endpoint: '/topics/latest' },
    { endpoint: '/archives', kind: 'membership' },
    { endpoint: '/files/entries', kind: 'membership' },
    { endpoint: '/files/entries/stats' },
    { endpoint: '/ai-usage-records', kind: 'membership' },
    { endpoint: '/ai-usage-records/stats' },
    { endpoint: '/ai-usage-records/timeline' },
    { endpoint: '/search/entities' },
    { endpoint: '/search/contents' }
  ])
  if (topicId) {
    bridge.changed([
      { endpoint: '/topics/:id', routeParams: { id: topicId } },
      { endpoint: '/topics/:topicId/messages', kind: 'membership', routeParams: { topicId } },
      { endpoint: '/topics/:topicId/tree', routeParams: { topicId } },
      { endpoint: '/topics/:topicId/path', kind: 'membership', routeParams: { topicId } }
    ])
  }
}

function ImportDialog({
  selection,
  bridge,
  onClose,
  onDone
}: {
  selection: ImportSelection
  bridge: Bridge
  onClose: () => void
  onDone: (opened: boolean) => void
}) {
  const { t } = useTranslation('rsLegacy')
  const [error, setError] = useState('')
  const [committed, setCommitted] = useState<ImportResult>()

  async function confirm() {
    setError('')
    let result: ImportResult
    try {
      result = committed ?? (await serialized(() => invoke<ImportResult>('legacy_import', selection.request)))
      setCommitted(result)
    } catch (reason) {
      setError(t('failed', { reason: reason instanceof Error ? reason.message : String(reason) }))
      return false
    }
    try {
      // 新导入的话题与首次启动时一样，需要补齐排序位置和模型选择。
      const catalog = await serialized(async () => readCatalog(await getDefaultModelId()))
      refreshLibrary(bridge, result)
      if (result.topicId) {
        const topic = catalog.topics.find((item) => item.id === result.topicId && !item.deletedAt)
        if (!topic) throw new Error(t('openFailed'))
        await ipcApi.request('navigation.focus_or_open_conversation', {
          target: { conversationType: 'assistant', conversationId: topic.id },
          title: topic.name
        })
      }
    } catch {
      setError(t('openFailed'))
      return false
    }
    const description = [
      t('totals', result),
      result.missingAttachments ? t('missing', { total: result.missingAttachments }) : '',
      result.wal ? t('includedWal') : '',
      !result.topicId ? t('noTopic') : ''
    ]
      .filter(Boolean)
      .join(' ')
    const title = t(result.topicId && result.existing && !result.imported ? 'opened' : 'done')
    if (result.missingAttachments) toast.warning({ title, description, timeout: 0 })
    else toast.success({ title, description })
    onDone(Boolean(result.topicId))
    return true
  }

  return (
    <ConfirmDialog
      open
      title={selection.title}
      contentClassName="rs-legacy-confirm"
      description={t('copy')}
      content={
        <div className="legacy-confirm">
          {selection.branch && <p>{t('branch', { index: selection.branch })}</p>}
          {selection.archived && <p>{t('archived')}</p>}
          <p>{t('existing')}</p>
          {selection.wal && <p role="status">{t('wal')}</p>}
          {!!committed?.missingAttachments && <p>{t('missing', { total: committed.missingAttachments })}</p>}
          {error && <p role="alert">{error}</p>}
        </div>
      }
      confirmText={t(committed && error ? 'retryOpen' : 'confirm')}
      cancelText={t('cancel')}
      onConfirm={confirm}
      onOpenChange={(next) => !next && onClose()}
    />
  )
}

function LegacyDialog({ open, resolve, returnTo, bridge }: PopupInjectedProps<void> & LegacyProps) {
  const { t } = useTranslation('rsLegacy')
  const [selection, setSelection] = useState<ImportSelection>()
  const opened = useRef(false)
  return (
    <>
      <Dialog open={open} onOpenChange={(next) => !next && !selection && resolve()}>
        <DialogContent
          closeLabel="关闭旧版资料"
          aria-describedby={undefined}
          className="rs-legacy-dialog"
          guardDismiss={!!selection}
          motion="fade-scale"
          onCloseAutoFocus={(event) => {
            if (opened.current) return event.preventDefault()
            if (returnTo instanceof HTMLElement && returnTo.isConnected) {
              event.preventDefault()
              returnTo.focus({ preventScroll: true })
            }
          }}>
          <DialogHeader>
            <DialogTitle>{t('title')}</DialogTitle>
          </DialogHeader>
          <Legacy onImport={setSelection} />
        </DialogContent>
      </Dialog>
      {open && selection && (
        <ImportDialog
          selection={selection}
          bridge={bridge}
          onClose={() => setSelection(undefined)}
          onDone={(navigated) => {
            opened.current = navigated
            resolve()
          }}
        />
      )}
    </>
  )
}

export const legacyPopup = createPopup<LegacyProps, void>(LegacyDialog)
