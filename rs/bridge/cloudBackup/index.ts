import { invoke } from '@tauri-apps/api/core'
import i18n from 'i18next'

import type { S3Config, WebDavConfig } from '@shared/types/backup'

import type { Bridge } from '../contract'

const messages = {
  'zh-CN': {
    manual: '仅手动备份。使用 HTTPS 连接远程服务器。账号和凭据仅用于当前页面，离开页面后需重新填写。',
    nutstore: '请在坚果云的安全选项中生成第三方应用密码，使用坚果云账号和应用密码连接 WebDAV。',
    address: '请填写有效的 HTTPS 地址，地址中不能包含账号、密码、查询参数或片段。',
    list: '连接 {{target}} 并读取该目录的 .nsrs 备份列表？',
    upload: '将备份上传到 {{target}}。不会覆盖同名文件。',
    filename: '请使用以 .nsrs 结尾的文件名，不要包含目录。'
  },
  'zh-TW': {
    manual: '僅手動備份。透過 HTTPS 連線遠端伺服器。帳號和憑證僅供目前頁面使用，離開後需重新輸入。',
    nutstore: '請在堅果雲安全選項中產生第三方應用程式密碼，以帳號和應用程式密碼連線 WebDAV。',
    address: '請輸入有效的 HTTPS 位址，不能含帳號、密碼、查詢參數或片段。',
    list: '連線至 {{target}} 並讀取該目錄的 .nsrs 備份清單？',
    upload: '將備份上傳至 {{target}}。不會覆寫同名檔案。',
    filename: '請使用以 .nsrs 結尾的檔名，不要包含目錄。'
  },
  'en-US': {
    manual:
      'Manual backups only. Use HTTPS for remote connections. Your account and credentials are cleared when you leave this page.',
    nutstore:
      'Generate an app password in Nutstore security settings. Connect to WebDAV using your Nutstore account and app password.',
    address: 'Enter an HTTPS URL without credentials, a query string or a fragment.',
    list: 'Connect to {{target}} and list the .nsrs backups in this folder?',
    upload: 'Upload the backup to {{target}}. Existing files will not be overwritten.',
    filename: 'Use a file name ending in .nsrs without a directory path.'
  }
}

type Config = WebDavConfig | S3Config

function destination(config: Config) {
  if ('webdavHost' in config) {
    return {
      endpoint: config.webdavHost,
      path: config.webdavPath ?? '',
      user: config.webdavUser,
      secret: config.webdavPass
    }
  }
  return {
    endpoint: config.endpoint,
    path: config.root ?? '',
    user: config.accessKeyId,
    secret: config.secretAccessKey,
    s3: { region: config.region, bucket: config.bucket }
  }
}

async function upload(config: Config) {
  await invoke('cloud_backup', {
    destination: destination(config),
    action: { kind: 'upload', fileName: config.fileName, skipFiles: config.skipBackupFile ?? false }
  })
  return { result: true, cleanupFailed: false }
}

function list(config: Config) {
  return invoke('cloud_backup', { destination: destination(config), action: { kind: 'list' } })
}

function restore(config: Config) {
  return invoke('cloud_backup', {
    destination: destination(config),
    action: { kind: 'restore', fileName: config.fileName }
  })
}

function remove(fileName: string, config: Config) {
  return invoke('cloud_backup', { destination: destination(config), action: { kind: 'delete', fileName } })
}

export function install(bridge: Bridge) {
  const register = () => {
    for (const [locale, bundle] of Object.entries(messages)) i18n.addResourceBundle(locale, 'rsCloudBackup', bundle)
  }
  if (i18n.isInitialized) register()
  else i18n.on('initialized', register)

  bridge.expose('backup', {
    backupToWebdav: upload,
    listWebdavFiles: list,
    restoreFromWebdav: restore,
    deleteWebdavFile: remove,
    backupToS3: upload,
    listS3Files: list,
    restoreFromS3: restore,
    deleteS3File: remove
  })
}
