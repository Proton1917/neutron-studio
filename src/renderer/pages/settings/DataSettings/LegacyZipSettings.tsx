import { FileArchive } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@cherrystudio/ui'
import {
  SettingDescription,
  SettingDivider,
  SettingRow,
  SettingRowTitle
} from '@renderer/components/SettingsPrimitives'
import { ipcApi } from '@renderer/ipc'
import { formatErrorMessage } from '@renderer/utils/error'

import { type LegacyZipResult, rsBackup } from './rsBackup'

export function LegacyZipSettings({ onImported }: { onImported?: () => void }) {
  const { t } = useTranslation('rsBackup')
  const [running, setRunning] = useState(false)
  const [result, setResult] = useState<LegacyZipResult>()
  const [error, setError] = useState('')
  const api = rsBackup()
  if (!api) return null

  async function openTopic() {
    if (!result?.topicId || !result.title) return
    setError('')
    try {
      await ipcApi.request('navigation.focus_or_open_conversation', {
        target: { conversationType: 'assistant', conversationId: result.topicId },
        title: result.title
      })
    } catch {
      setError(t('openFailed', { ns: 'rsLegacy' }))
    }
  }

  const choose = async () => {
    setError('')
    setRunning(true)
    try {
      const report = await api.importLegacyZip()
      if (report) {
        setResult(report)
        onImported?.()
      }
    } catch (reason) {
      setResult(undefined)
      setError(formatErrorMessage(reason))
    } finally {
      setRunning(false)
    }
  }

  return (
    <>
      <SettingDivider />
      <SettingRow>
        <SettingRowTitle>{t('legacyChats')}</SettingRowTitle>
        <Button variant="outline" disabled={running} loading={running} onClick={choose}>
          <FileArchive size={14} />
          {t('importZip')}
        </Button>
      </SettingRow>
      <SettingDescription>{t('mergeZip')}</SettingDescription>
      {result && (
        <div className="space-y-2" role="status">
          <p>{t('totals', { ...result, ns: 'rsLegacy' })}</p>
          {result.missingAttachments > 0 && <p>{t('missing', { ns: 'rsLegacy', total: result.missingAttachments })}</p>}
          {result.refreshFailed && <p>{t('openFailed', { ns: 'rsLegacy' })}</p>}
          {!result.topicId && <p>{t('noTopic', { ns: 'rsLegacy' })}</p>}
          {result.topicId && result.title && (
            <Button variant="outline" disabled={running} onClick={openTopic}>
              {t('openTopic')}
            </Button>
          )}
        </div>
      )}
      {error && (
        <p className="text-sm text-error" role="alert">
          {error}
        </p>
      )}
    </>
  )
}
