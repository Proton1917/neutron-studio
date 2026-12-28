import { invoke } from '@tauri-apps/api/core'
import i18n from 'i18next'

import type { RsBackup } from '@renderer/pages/settings/DataSettings/rsBackup'

import type { Bridge } from '../contract'

const messages = {
  'zh-CN': {
    full: '将助手、话题、消息、翻译、阅读偏好、附件、文件库和绘图保存为 .nsrs 文件。',
    slim: '精简备份包含助手、话题、消息、翻译和阅读偏好，跳过消息附件、文件库和绘图。',
    privacy: '备份文件未加密。请妥善保管聊天和文件中的私人内容。服务商、MCP 和凭据配置留在本机。',
    restore:
      '请选择可信的 .nsrs 备份。确认后将替换聊天、翻译和阅读偏好，完整备份还会替换文件库和绘图。窗口会重新加载，请先保存草稿并结束临时会话。',
    points: '恢复前的资料',
    retention: '每次恢复前会保留当前资料，最近两份可在此恢复。'
  },
  'zh-TW': {
    full: '將助手、話題、訊息、翻譯、閱讀偏好、附件、檔案庫和繪圖儲存為 .nsrs 檔案。',
    slim: '精簡備份包含助手、話題、訊息、翻譯和閱讀偏好，略過訊息附件、檔案庫和繪圖。',
    privacy: '備份檔未加密。請妥善保管聊天和檔案中的私人內容。服務商、MCP 和憑證設定留在本機。',
    restore:
      '請選擇可信的 .nsrs 備份。確認後會取代聊天、翻譯和閱讀偏好，完整備份也會取代檔案庫和繪圖。視窗將重新載入，請先儲存草稿並結束臨時對話。',
    points: '還原前的資料',
    retention: '每次還原前會保留目前資料，可在此還原最近兩份。'
  },
  'en-US': {
    full: 'Save assistants, topics, messages, translations, reading preferences, attachments, files and paintings to an .nsrs file.',
    slim: 'Save assistants, topics, messages, translations and reading preferences without attachments, files or paintings.',
    privacy:
      'Backups are unencrypted. Keep private chat and file contents safe. Provider, MCP and credential settings stay on this device.',
    restore:
      'Choose a trusted .nsrs file. Restoring replaces chats, translations and reading preferences. Full backups also replace files and paintings. Save drafts and close temporary chats before the window reloads.',
    points: 'Before your last restore',
    retention: 'RS saves the current data before each restore. The two most recent copies are available here.'
  }
}

export function install(bridge: Bridge) {
  const register = () => {
    for (const [locale, bundle] of Object.entries(messages)) i18n.addResourceBundle(locale, 'rsBackup', bundle)
  }
  if (i18n.isInitialized) register()
  else i18n.on('initialized', register)

  const api: RsBackup = {
    save: (skipFiles) => invoke('local_backup', { request: { action: 'export', skipFiles } }),
    points: () => invoke('local_backup', { request: { action: 'points' } }),
    restore: (id) => invoke('local_backup', { request: id ? { action: 'recover', id } : { action: 'restore' } })
  }
  bridge.expose('rsBackup', api)
}
