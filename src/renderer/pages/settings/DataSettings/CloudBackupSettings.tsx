import dayjs from 'dayjs'
import { FolderOpen, Save } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Button, Input, RowFlex, Switch } from '@cherrystudio/ui'
import { usePreference } from '@data/hooks/usePreference'
import { S3BackupManager } from '@renderer/components/S3BackupManager'
import {
  SettingDescription,
  SettingDivider,
  SettingGroup,
  SettingRow,
  SettingRowTitle,
  SettingTitle
} from '@renderer/components/SettingsPrimitives'
import { WebdavBackupManager } from '@renderer/components/WebdavBackupManager'
import { WebdavBackupModal } from '@renderer/components/WebdavModals'
import { useTheme } from '@renderer/hooks/useTheme'
import { settingsControlClasses } from '@renderer/pages/settings/settingsStyles'
import { popup } from '@renderer/services/popup'
import { toast } from '@renderer/services/toast'
import { formatErrorMessage } from '@renderer/utils/error'
import type { S3Config, WebDavConfig } from '@shared/types/backup'
import { NUTSTORE_HOST } from '@shared/utils/nutstore'

type Service = 'webdav' | 'nutstore' | 's3'
type Config = WebDavConfig | S3Config

function server(address: string) {
  if (!URL.canParse(address) || /[\\@?#\s]/.test(address)) return
  const url = new URL(address)
  if (url.protocol !== 'https:' && !(url.protocol === 'http:' && ['127.0.0.1', '[::1]'].includes(url.hostname))) return
  return url.href.replace(/\/+$/, '')
}

export default function CloudBackupSettings({ service }: { service: Service }) {
  const { t } = useTranslation()
  const { theme } = useTheme()
  const s3 = service === 's3'
  const nutstore = service === 'nutstore'
  const [saved, setSaved] = usePreference(s3 ? 'data.backup.s3.endpoint' : 'data.backup.webdav.host')
  const [region, setRegion] = usePreference('data.backup.s3.region')
  const [bucket, setBucket] = usePreference('data.backup.s3.bucket')
  const [path, setPath] = usePreference(
    s3 ? 'data.backup.s3.root' : nutstore ? 'data.backup.nutstore.path' : 'data.backup.webdav.path'
  )
  const [skip, setSkip] = usePreference(`data.backup.${service}.skip_backup_file`)
  const [draft, setDraft] = useState<string>()
  const [user, setUser] = useState('')
  const [secret, setSecret] = useState('')
  const [upload, setUpload] = useState<Config>()
  const [manager, setManager] = useState<Config>()
  const [fileName, setFileName] = useState('')
  const [busy, setBusy] = useState(false)

  const address = nutstore ? NUTSTORE_HOST : (draft ?? saved)
  const endpoint = server(address)
  const ready = endpoint && secret && user.trim() && (!s3 || (region.trim() && bucket.trim()))
  const title = t(
    s3 ? 'settings.data.s3.title.label' : nutstore ? 'settings.data.nutstore.title' : 'settings.data.webdav.title'
  )
  const manage = t(
    s3
      ? 'settings.data.s3.backup.manager.button'
      : nutstore
        ? 'settings.data.nutstore.restore.button'
        : 'settings.data.webdav.restore.button'
  )
  const backup = t(
    s3
      ? 'settings.data.s3.backup.button'
      : nutstore
        ? 'settings.data.nutstore.backup.button'
        : 'settings.data.webdav.backup.button'
  )
  const restoreConfirmContent = t('restore', { ns: 'rsBackup' })

  function config(): Config {
    const target = endpoint ?? ''
    return s3
      ? {
          endpoint: target,
          region,
          bucket,
          root: path,
          accessKeyId: user,
          secretAccessKey: secret,
          skipBackupFile: skip,
          autoSync: false,
          syncInterval: 0,
          maxBackups: 0
        }
      : { webdavHost: target, webdavPath: path, webdavUser: user, webdavPass: secret, skipBackupFile: skip }
  }

  function target(current: Config) {
    return 'webdavHost' in current
      ? [current.webdavHost, current.webdavPath?.replace(/^\/+/, '')].filter(Boolean).join('/')
      : [current.endpoint, current.bucket, current.root?.replace(/^\/+/, '')].filter(Boolean).join('/')
  }

  async function manageBackups() {
    const current = config()
    const confirmed = await popup.confirm({
      title: manage,
      content: t('list', { ns: 'rsCloudBackup', target: target(current) }),
      okText: t('common.confirm'),
      cancelText: t('common.cancel')
    })
    if (confirmed) setManager(current)
  }

  async function restore(name: string) {
    if (!manager) return
    if ('webdavHost' in manager) await window.api.backup.restoreFromWebdav({ ...manager, fileName: name })
    else await window.api.backup.restoreFromS3({ ...manager, fileName: name })
    window.location.reload()
  }

  async function submit() {
    if (!upload || busy) return
    if (!fileName.endsWith('.nsrs') || fileName.startsWith('.') || /[\\/]/.test(fileName)) {
      toast.error(t('filename', { ns: 'rsCloudBackup' }))
      return
    }
    setBusy(true)
    try {
      if ('webdavHost' in upload) await window.api.backup.backupToWebdav({ ...upload, fileName })
      else await window.api.backup.backupToS3({ ...upload, fileName })
      toast.success(t('message.backup.success'))
      setUpload(undefined)
    } catch (error) {
      toast.error(formatErrorMessage(error))
    } finally {
      setBusy(false)
    }
  }

  function field(
    id: string,
    label: string,
    value: string,
    change: (next: string) => void,
    type = 'text',
    placeholder = label
  ) {
    const host = type === 'url'
    return (
      <>
        <SettingDivider />
        <SettingRow id={`setting-data-${service}-${id}`} className="scroll-mt-6">
          <SettingRowTitle>{label}</SettingRowTitle>
          <Input
            aria-label={label}
            className={settingsControlClasses.text}
            type={type}
            readOnly={host && nutstore}
            autoComplete="off"
            placeholder={placeholder}
            value={value}
            onChange={(e) => {
              if (type !== 'password') setSecret('')
              change(e.target.value)
            }}
            onBlur={() => {
              if (host && !nutstore && (!address || endpoint)) void setSaved(endpoint ?? '')
            }}
          />
        </SettingRow>
      </>
    )
  }

  return (
    <SettingGroup theme={theme}>
      <SettingTitle>{title}</SettingTitle>
      <SettingDescription>{t('manual', { ns: 'rsCloudBackup' })}</SettingDescription>
      {nutstore && <SettingDescription>{t('nutstore', { ns: 'rsCloudBackup' })}</SettingDescription>}
      {field(
        s3 ? 'endpoint' : 'host',
        t(s3 ? 'settings.data.s3.endpoint.label' : 'settings.data.webdav.host.label'),
        address,
        (value) => {
          setDraft(value)
          setUser('')
        },
        'url',
        s3 ? t('settings.data.s3.endpoint.placeholder') : 'https://dav.example.com'
      )}
      {address && !endpoint && (
        <SettingDescription role="alert">{t('address', { ns: 'rsCloudBackup' })}</SettingDescription>
      )}
      {s3 &&
        field(
          'region',
          t('settings.data.s3.region.label'),
          region,
          setRegion,
          'text',
          t('settings.data.s3.region.placeholder')
        )}
      {s3 &&
        field(
          'bucket',
          t('settings.data.s3.bucket.label'),
          bucket,
          setBucket,
          'text',
          t('settings.data.s3.bucket.placeholder')
        )}
      {field(
        s3 ? 'root' : 'path',
        t(
          s3
            ? 'settings.data.s3.root.label'
            : nutstore
              ? 'settings.data.nutstore.path.label'
              : 'settings.data.webdav.path.label'
        ),
        path,
        setPath
      )}
      {field(
        s3 ? 'access-key' : 'user',
        t(
          s3
            ? 'settings.data.s3.accessKeyId.label'
            : nutstore
              ? 'settings.data.nutstore.username'
              : 'settings.data.webdav.user'
        ),
        user,
        setUser
      )}
      {field(
        'password',
        t(s3 ? 'settings.data.s3.secretAccessKey.label' : 'settings.data.webdav.password'),
        secret,
        setSecret,
        'password'
      )}
      <SettingDivider />
      <SettingRow>
        <SettingRowTitle>{t('settings.data.backup.skip_file_data_title')}</SettingRowTitle>
        <Switch aria-label={t('settings.data.backup.skip_file_data_title')} checked={skip} onCheckedChange={setSkip} />
      </SettingRow>
      <SettingDescription>{t(skip ? 'slim' : 'full', { ns: 'rsBackup' })}</SettingDescription>
      <SettingDivider />
      <SettingRow>
        <SettingRowTitle>{t('settings.general.backup.title')}</SettingRowTitle>
        <RowFlex className="flex-wrap items-center justify-end gap-2">
          <Button
            variant="outline"
            disabled={!ready || busy}
            onClick={() => {
              setFileName(`neutron-studio-rs.${dayjs().format('YYYYMMDDHHmmss')}.nsrs`)
              setUpload(config())
            }}>
            <Save size={14} />
            {backup}
          </Button>
          <Button variant="outline" disabled={!ready || busy} onClick={manageBackups}>
            <FolderOpen size={14} />
            {manage}
          </Button>
        </RowFlex>
      </SettingRow>
      {upload && (
        <WebdavBackupModal
          isModalVisible
          handleBackup={submit}
          handleCancel={() => {
            if (!busy) setUpload(undefined)
          }}
          backuping={busy}
          customFileName={fileName}
          setCustomFileName={setFileName}
          customLabels={{
            modalTitle: t(
              s3
                ? 'settings.data.s3.backup.modal.title'
                : nutstore
                  ? 'settings.data.nutstore.backup.modal.title'
                  : 'settings.data.webdav.backup.modal.title'
            )
          }}
          description={
            <div className="space-y-2 break-all text-sm">
              <p>{t('upload', { ns: 'rsCloudBackup', target: target(upload) })}</p>
              <p>{t(upload.skipBackupFile ? 'slim' : 'full', { ns: 'rsBackup' })}</p>
              <p>{t('privacy', { ns: 'rsBackup' })}</p>
            </div>
          }
        />
      )}
      {manager &&
        ('webdavHost' in manager ? (
          <WebdavBackupManager
            visible
            onClose={() => setManager(undefined)}
            webdavConfig={manager}
            restoreMethod={restore}
            customLabels={{ restoreConfirmContent }}
          />
        ) : (
          <S3BackupManager
            visible
            onClose={() => setManager(undefined)}
            s3Config={manager}
            restoreMethod={restore}
            restoreConfirmContent={restoreConfirmContent}
          />
        ))}
    </SettingGroup>
  )
}
