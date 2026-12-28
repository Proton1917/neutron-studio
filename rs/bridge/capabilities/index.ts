import i18n from 'i18next'

import type { RsFeature } from '@renderer/utils/rsAvailability'

import type { Bridge } from '../contract'

const messages: Record<string, Record<RsFeature, string>> = {
  'zh-CN': {
    dependencies: 'MCP 可使用本机已有的命令。安装或更新请使用系统包管理器。',
    systemOptions: '硬件加速由 macOS 的 WKWebView 管理。',
    cdp: '当前窗口使用 macOS 的 WKWebView，不支持 CDP。未开放调试端口。',
    voice: 'RS 暂不支持本地听写和语音朗读。',
    knowledge: 'RS 暂不支持创建、检索或写入知识库。可在对话中直接添加附件。',
    ocr: 'RS 暂不支持从图片中提取文字（OCR）。',
    documents: 'RS 暂不支持将文档转换为 Markdown。可在对话中直接添加 PDF 或文本附件。',
    gateway: 'RS 未提供统一网关，无法启动本机或局域网 API 服务。',
    pairing: '设备配对需要统一网关，RS 暂不支持配对。',
    localModels: 'RS 暂不支持下载或运行本地语音、OCR 和嵌入模型。'
  },
  'zh-TW': {
    dependencies: 'MCP 可使用本機已有的指令。安裝或更新請使用系統套件管理器。',
    systemOptions: '硬體加速由 macOS 的 WKWebView 管理。',
    cdp: '目前視窗使用 macOS 的 WKWebView，不支援 CDP。未開放偵錯連接埠。',
    voice: 'RS 目前不支援本機聽寫和語音朗讀。',
    knowledge: 'RS 目前不支援建立、搜尋或寫入知識庫。可在對話中直接加入附件。',
    ocr: 'RS 目前不支援從圖片中擷取文字（OCR）。',
    documents: 'RS 目前不支援將文件轉換為 Markdown。可在對話中直接加入 PDF 或文字附件。',
    gateway: 'RS 未提供統一閘道，無法啟動本機或區域網路 API 服務。',
    pairing: '裝置配對需要統一閘道，RS 目前不支援配對。',
    localModels: 'RS 目前不支援下載或執行本機語音、OCR 和嵌入模型。'
  },
  'en-US': {
    dependencies: 'MCP can use local commands. Use your package manager to install or update them.',
    systemOptions: 'macOS WKWebView manages hardware acceleration.',
    cdp: 'This window uses macOS WKWebView, which does not support CDP. No debugging port is open.',
    voice: 'Local dictation and read-aloud are unavailable in RS.',
    knowledge: 'RS cannot create, search or save to knowledge bases. You can attach files directly in chat.',
    ocr: 'Image text extraction (OCR) is unavailable in RS.',
    documents: 'RS cannot convert documents to Markdown. You can attach PDFs and text files directly in chat.',
    gateway: 'The API gateway is unavailable in RS. It cannot host a local or LAN API server.',
    pairing: 'Device pairing requires the API gateway and is unavailable in RS.',
    localModels: 'RS cannot download or run local speech, OCR or embedding models.'
  }
}

function registerMessages() {
  for (const [locale, bundle] of Object.entries(messages)) i18n.addResourceBundle(locale, 'rsCapabilities', bundle)
}

export function install(bridge: Bridge) {
  if (i18n.isInitialized) registerMessages()
  else i18n.on('initialized', registerMessages)
  const unavailable = (feature: RsFeature) =>
    i18n.isInitialized ? i18n.t(feature, { ns: 'rsCapabilities' }) : messages['en-US'][feature]
  bridge.expose('rsUnavailable', unavailable)
  bridge.rpc('file_processing.list_available_processors', () => ({ processorIds: [] }))
  bridge.rpc('file_processing.start_task', ({ feature }) => {
    throw new Error(unavailable(feature === 'image_to_text' ? 'ocr' : 'documents'))
  })
}
