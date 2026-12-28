import { invoke } from '@tauri-apps/api/core'
import i18n from 'i18next'

import type { RsBackup } from '@renderer/pages/settings/DataSettings/rsBackup'

import type { Bridge } from '../contract'
import type { ImportResult } from '../legacy/popup'
import { readCatalog, serialized } from '../library/state'
import { getDefaultModelId } from '../providers/state'

const messages = {
  'zh-CN': {
    legacyChats: '旧版对话',
    importZip: '导入旧版 ZIP',
    openTopic: '打开话题',
    mergeZip:
      '从 v7 全量或精简备份合并助手、话题和消息。保留已导入话题的现有内容和分支。精简备份可能缺少附件。账号、密钥、权限和浏览器数据不会导入。',
    full: '将助手、话题、消息、翻译、阅读偏好、附件、文件库和绘图保存为 .nsrs 文件。',
    slim: '精简备份包含助手、话题、消息、翻译和阅读偏好，跳过消息附件、文件库和绘图。',
    privacy: '备份文件未加密。请妥善保管聊天和文件中的私人内容。服务商、MCP 和凭据配置留在本机。',
    restore:
      '请选择可信的 .nsrs 备份。确认后将替换聊天、翻译和阅读偏好，完整备份还会替换文件库和绘图。窗口会重新加载，请先保存草稿并结束临时会话。',
    points: '恢复前的资料',
    retention: '每次恢复前会保留当前资料，最近两份可在此恢复。'
  },
  'zh-TW': {
    legacyChats: '舊版對話',
    importZip: '匯入舊版 ZIP',
    openTopic: '開啟話題',
    mergeZip:
      '從 v7 完整或精簡備份合併助手、話題和訊息。保留已匯入話題的現有內容和分支。精簡備份可能缺少附件。帳號、金鑰、權限和瀏覽器資料不會匯入。',
    full: '將助手、話題、訊息、翻譯、閱讀偏好、附件、檔案庫和繪圖儲存為 .nsrs 檔案。',
    slim: '精簡備份包含助手、話題、訊息、翻譯和閱讀偏好，略過訊息附件、檔案庫和繪圖。',
    privacy: '備份檔未加密。請妥善保管聊天和檔案中的私人內容。服務商、MCP 和憑證設定留在本機。',
    restore:
      '請選擇可信的 .nsrs 備份。確認後會取代聊天、翻譯和閱讀偏好，完整備份也會取代檔案庫和繪圖。視窗將重新載入，請先儲存草稿並結束臨時對話。',
    points: '還原前的資料',
    retention: '每次還原前會保留目前資料，可在此還原最近兩份。'
  },
  'en-US': {
    legacyChats: 'Legacy conversations',
    importZip: 'Import legacy ZIP',
    openTopic: 'Open conversation',
    mergeZip:
      'Merge assistants, conversations and messages from a full or slim v7 backup. Existing imports keep their current content and branches. Slim backups may lack attachments. Accounts, keys, permissions and browser data stay out of RS.',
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
    importLegacyZip: () =>
      serialized(async () => {
        const result = await invoke<ImportResult | null>('local_backup', { request: { action: 'importLegacyZip' } })
        if (!result) return null
        try {
          const { refreshLibrary } = await import('../legacy/popup')
          const catalog = await readCatalog(await getDefaultModelId())
          refreshLibrary(bridge, result)
          const topic = catalog.topics.find((row) => row.id === result.topicId && !row.deletedAt)
          return { ...result, title: topic?.name }
        } catch {
          return { ...result, refreshFailed: true }
        }
      }),
    save: (skipFiles) => invoke('local_backup', { request: { action: 'export', skipFiles } }),
    points: () => invoke('local_backup', { request: { action: 'points' } }),
    restore: (id) => invoke('local_backup', { request: id ? { action: 'recover', id } : { action: 'restore' } })
  }
  bridge.expose('rsBackup', api)
}
