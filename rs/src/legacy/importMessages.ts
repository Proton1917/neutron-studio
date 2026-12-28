import i18n from 'i18next'

const zh = {
  title: '旧版资料与导入',
  previewFile: '预览「{{name}}」',
  collapseFile: '收起「{{name}}」',
  previewLoading: '正在读取附件…',
  previewError: '附件损坏或无法显示，请检查旧版原文件。',
  docxInput: 'DOCX 默认只发送正文',
  docxDetails: '原件留在本机。模型支持时，发送前可选择 PDF 或逐页图片。',
  docxTitle: '选择 Word 发送方式',
  docxRecipients: '发送给 {{models}}。原件留在本机，后续对话沿用本条消息的选择。',
  docxText: '仅正文',
  docxPdf: '保留版式的 PDF',
  docxImages: '按页发送图片',
  docxTextNote: '正文不含嵌图和版式。',
  docxLayoutNote: '本机排版的分页和字体可能与 Word 有差别。PDF 由每页的图片组成，没有可选文字。',
  docxImageCost: '每页图片按视觉输入计费，页数越多，费用可能越高。',
  docxChanged: '当前模型不支持上次的发送方式。请确认本次选择，原消息保持不变。',
  docxBusy: '正在排版「{{name}}」…',
  docxLimit: '排版后的文件合计超过 100 MiB。请减少附件或选择仅正文。',
  docxError: '无法完成排版，请检查文件或选择仅正文。',
  docxCancelled: '已取消发送，Word 原件仍保留在草稿中。',
  docxSend: '确认发送',
  browse: '只读浏览旧版消息和工具记录。导入到 RS 后可以继续对话并使用可读取的附件。',
  all: '导入全部',
  assistant: '导入此助手',
  continue: '导入并继续',
  allTitle: '导入全部助手和话题（共 {{total}} 个话题）？',
  assistantTitle: '导入助手「{{name}}」及其全部 {{total}} 个话题？',
  topicTitle: '导入话题「{{name}}」并继续对话？',
  branch: '首次导入会保留所有分支，打开分支 {{index}}。',
  archived: '首次导入时，这个话题会在 RS 中恢复到话题列表。',
  copy: '消息和可读取的附件将复制到本机 RS。旧版资料保持不变，不会复制密钥或发送消息。',
  existing: '已导入的话题会保留 RS 中的内容和当前分支。',
  wal: '导入时会一并读取旧版写入日志中已提交的记录。如果旧版资料正在更新，请稍后再试。',
  includedWal: '已读取旧版写入日志中已提交的记录。',
  confirm: '确认导入',
  cancel: '取消',
  failed: '导入失败。{{reason}}',
  openFailed: '资料已导入，但未能打开话题。可以重新打开，或从 RS 话题列表中查找。',
  retryOpen: '重新打开话题',
  done: '导入完成',
  opened: '已打开 RS 中已有的话题',
  totals: '新增 {{imported}} 个话题、{{messages}} 条消息和 {{attachments}} 个附件。已存在 {{existing}} 个话题。',
  missing: '有 {{total}} 个附件未能复制，请检查旧版原文件。',
  noTopic: '没有可直接打开的话题。已归档的话题可在「设置 → 归档」中恢复。'
}

const en: typeof zh = {
  title: 'Legacy data and import',
  previewFile: 'Preview “{{name}}”',
  collapseFile: 'Collapse “{{name}}”',
  previewLoading: 'Reading attachment…',
  previewError: 'This attachment is damaged or cannot be displayed. Check the original file.',
  docxInput: 'DOCX sends body text by default',
  docxDetails: 'The original stays on this Mac. Supported models can receive a PDF or page images instead.',
  docxTitle: 'Choose how to send Word documents',
  docxRecipients:
    'Send to {{models}}. The originals stay on this Mac. Future turns use the choice saved with this message.',
  docxText: 'Body text only',
  docxPdf: 'PDF with layout',
  docxImages: 'One image per page',
  docxTextNote: 'Body text omits embedded images and formatting.',
  docxLayoutNote: 'Page breaks and fonts may differ from Word. The PDF contains page images without selectable text.',
  docxImageCost: 'Each page is billed as visual input. More pages may cost more.',
  docxChanged:
    'The previous format is unavailable with the selected models. Confirm a new format for this turn. The original message stays unchanged.',
  docxBusy: 'Rendering “{{name}}”…',
  docxLimit: 'Rendered files exceed 100 MiB in total. Remove a document or choose body text only.',
  docxError: 'Could not render the document. Check the file or choose body text only.',
  docxCancelled: 'Send cancelled. Your Word documents are still in the draft.',
  docxSend: 'Confirm and send',
  browse:
    'Browse messages and tool records in read-only mode. Import them into RS to continue chatting and use available attachments.',
  all: 'Import all',
  assistant: 'Import this assistant',
  continue: 'Import and continue',
  allTitle: 'Import all assistants and conversations ({{total}} conversations)?',
  assistantTitle: 'Import “{{name}}” and all {{total}} conversations?',
  topicTitle: 'Import “{{name}}” and continue chatting?',
  branch: 'The first import keeps all branches and opens branch {{index}}.',
  archived: 'On first import, this archived conversation will appear in your RS conversation list.',
  copy: 'RS copies messages and available attachments to this Mac. The originals stay unchanged. No credentials are copied or messages sent.',
  existing: 'Previously imported conversations keep their RS history and selected branch.',
  wal: 'The import includes committed changes in the write-ahead log. If the old app is updating its data, try again later.',
  includedWal: 'The import included committed changes from the write-ahead log.',
  confirm: 'Confirm import',
  cancel: 'Cancel',
  failed: 'Import failed. {{reason}}',
  openFailed:
    'Imported successfully, but the conversation could not be opened. Try opening it again or find it in the RS conversation list.',
  retryOpen: 'Open conversation again',
  done: 'Import complete',
  opened: 'Opened the existing RS conversation',
  totals:
    'New conversations {{imported}} · Messages {{messages}} · Attachments {{attachments}} · Existing conversations {{existing}}',
  missing: 'Could not copy {{total}} attachments. Check the original files.',
  noTopic: 'No active conversations to open. You can restore archived conversations in Settings → Archive.'
}

export function registerImportMessages() {
  function register() {
    i18n.addResourceBundle('zh-CN', 'rsLegacy', zh)
    i18n.addResourceBundle('en-US', 'rsLegacy', en)
  }
  if (i18n.isInitialized) register()
  else i18n.on('initialized', register)
}
