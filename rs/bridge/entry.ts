import { invoke } from '@tauri-apps/api/core'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'

import { createBridge } from './runtime'
import { install as installWebKit } from './webkit'

async function boot() {
  console.time('init')
  const quick = getCurrentWebviewWindow().label === 'quick'
  if (quick) {
    document.title = '快捷助手'
    document.documentElement.dataset.rsWindow = 'quick'
    document.querySelector('meta[name="logger-window-source"]')?.setAttribute('content', 'quickAssistant')
  }
  const runtime = createBridge()
  installWebKit(runtime.bridge)
  const { installModules } = await import('./modules')
  installModules(runtime.bridge)
  await runtime.start()
  if (quick) await import('./quick/entry')
  else await import('@renderer/windows/main/entryPoint')
}

void boot().catch((error: unknown) => {
  document.getElementById('spinner')?.remove()
  const root = document.getElementById('root')!
  const box = document.createElement('main')
  box.style.cssText = 'margin:12vh auto;max-width:520px;font:15px/1.6 system-ui;padding:2rem;overflow-wrap:anywhere'
  const title = document.createElement('h2')
  title.textContent = 'Neutron Studio RS 无法打开工作区'
  const detail = document.createElement('p')
  detail.textContent = error instanceof Error ? error.message : String(error)
  const retry = document.createElement('button')
  retry.textContent = '重新打开'
  retry.onclick = () => location.reload()
  box.append(title, detail, retry)
  if (detail.textContent.startsWith('RS 设置文件无效')) {
    const recover = document.createElement('button')
    recover.textContent = '保留损坏的设置并恢复默认值'
    recover.onclick = async () => {
      if (!confirm('保留当前设置文件并建立一份默认设置？对话和钥匙串不会被删除。')) return
      recover.disabled = true
      try {
        await invoke('reset_invalid_settings')
        location.reload()
      } catch (reason) {
        detail.textContent = String(reason)
        recover.disabled = false
      }
    }
    box.append(recover)
  }
  root.replaceChildren(box)
})
