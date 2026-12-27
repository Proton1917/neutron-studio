import { invoke } from '@tauri-apps/api/core'

import { COMPOSER_CLIPBOARD_FRAGMENT_MIME as fragmentType } from '@renderer/utils/message/composerClipboard'

const plain = 'text/plain'
const html = 'text/html'
const png = 'image/png'

function read(blob: Blob, binary: boolean) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = () => reject(reader.error)
    reader.onload = () => {
      const value = reader.result as string
      resolve(binary ? value.slice(value.indexOf(',') + 1) : value)
    }
    if (binary) reader.readAsDataURL(blob)
    else reader.readAsText(blob)
  })
}

async function writeText(text: string) {
  await invoke('sharing_write', { data: { kind: 'text', text } })
}

async function write(items: readonly ClipboardItem[]) {
  if (items.length !== 1) throw new Error('一次只能复制一项内容。')
  const [item] = items
  if (item.types.includes(png)) {
    const image = await item.getType(png)
    await invoke('sharing_write', { data: { kind: 'image', png: await read(image, true) } })
    return
  }
  if (!item.types.includes(plain)) throw new Error('此内容不支持复制。')
  const [text, rich, fragment] = await Promise.all(
    [plain, html, fragmentType].map(async (type) =>
      item.types.includes(type) ? read(await item.getType(type), false) : undefined
    )
  )
  await invoke('sharing_write', { data: { kind: 'text', text, html: rich, fragment } })
}

export function installClipboard() {
  // WKWebView loses transient activation during image encoding and lazy imports.
  // Keep native read/paste, selection copying and the editor's own copy event intact.
  const clipboard = navigator.clipboard
  if (clipboard) {
    Object.defineProperties(clipboard, {
      write: { value: write, configurable: true },
      writeText: { value: writeText, configurable: true }
    })
  } else {
    Object.defineProperty(navigator, 'clipboard', { value: { write, writeText }, configurable: true })
  }

  // WebKit stores a custom type on an in-memory ClipboardItem, but declines to write it.
  const supports = window.ClipboardItem?.supports?.bind(window.ClipboardItem)
  if (supports && !supports(fragmentType)) {
    Object.defineProperty(window.ClipboardItem, 'supports', {
      value: (type: string) => type === fragmentType || supports(type),
      configurable: true
    })
  }
}
