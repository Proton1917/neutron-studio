import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  Button,
  CircularProgress,
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '@cherrystudio/ui'
import { usePreference } from '@data/hooks/usePreference'
import { getBackupProgressLabelKey } from '@renderer/i18n/label'
import { backup } from '@renderer/services/BackupService'
import { createPopup, type PopupInjectedProps } from '@renderer/services/popup'
import { toast } from '@renderer/services/toast'
import { getLocalizedBackupErrorMessage } from '@renderer/utils/backup'
import { formatErrorMessage } from '@renderer/utils/error'
import { IpcChannel } from '@shared/IpcChannel'

import { rsBackup } from './rsBackup'

interface OwnProps {
  forceFullBackup?: boolean
}

type Props = OwnProps & PopupInjectedProps<void>

type ProgressStageType = 'preparing' | 'copying_database' | 'copying_files' | 'compressing' | 'completed'

interface ProgressData {
  stage: ProgressStageType
  progress: number
  total: number
}

const PopupContainer: React.FC<Props> = ({ forceFullBackup = false, open, resolve }) => {
  const [progressData, setProgressData] = useState<ProgressData>()
  const [submitting, setSubmitting] = useState(false)
  const { t } = useTranslation()
  const [skipBackupFile] = usePreference('data.backup.general.skip_backup_file')

  const local = rsBackup()
  const slim = !forceFullBackup && skipBackupFile

  useEffect(() => {
    const removeListener = window.electron.ipcRenderer.on(IpcChannel.BackupProgress, (_, data: ProgressData) => {
      setProgressData(data)
    })

    return () => {
      removeListener()
    }
  }, [])

  const onOk = async () => {
    setSubmitting(true)
    try {
      if (local) {
        if (await local.save(slim)) toast.success(t('message.backup.success'))
      } else {
        await backup(slim)
      }
      resolve()
    } catch (error) {
      toast.error(local ? formatErrorMessage(error) : getLocalizedBackupErrorMessage(error))
      setProgressData(undefined)
      setSubmitting(false)
    }
  }

  const onCancel = () => {
    resolve()
  }

  const getProgressText = () => {
    if (!progressData) return ''

    if (progressData.stage === 'copying_files') {
      return t('backup.progress.copying_files', {
        progress: Math.floor(progressData.progress)
      })
    }
    return t(getBackupProgressLabelKey(progressData.stage))
  }

  const isDisabled = submitting || (progressData ? progressData.stage !== 'completed' : false)

  const title = t('backup.title')
  const okText = t('backup.confirm.button')
  const content = local ? (
    <div className="space-y-2">
      <p>{t(slim ? 'slim' : 'full', { ns: 'rsBackup' })}</p>
      <p>{t('privacy', { ns: 'rsBackup' })}</p>
    </div>
  ) : (
    t('backup.content')
  )

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => !nextOpen && !(local && submitting) && onCancel()}>
      <DialogContent
        closeOnOverlayClick={false}
        className="sm:max-w-[520px]"
        onPointerDownOutside={(event) => event.preventDefault()}>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
        </DialogHeader>
        {!progressData && <div>{content}</div>}
        {progressData && (
          <div className="flex flex-col items-center gap-4 py-5 text-center">
            <CircularProgress
              value={Math.floor(progressData.progress)}
              size={72}
              strokeWidth={6}
              showLabel
              renderLabel={(progress) => `${progress}%`}
            />
            <div>{getProgressText()}</div>
          </div>
        )}
        <DialogFooter>
          <Button variant="outline" disabled={isDisabled} onClick={onCancel}>
            {t('common.cancel')}
          </Button>
          <Button disabled={isDisabled} onClick={onOk} loading={!!local && submitting}>
            {okText}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

const BackupPopup = createPopup<OwnProps, void>(PopupContainer)

export default BackupPopup
