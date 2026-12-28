import { invoke } from '@tauri-apps/api/core'
import i18n from 'i18next'

import type { ExternalTool, SystemOptions } from '@renderer/pages/settings/systemOptions'
import type { BinaryToolSnapshot } from '@shared/types/binary'

import type { Bridge } from '../contract'

const messages = {
  'zh-CN': {
    isolated: '隔离资料模式不会读取或更改 macOS 登录项。',
    unavailable: '无法使用登录项，请从已签名的应用打开。',
    requiresApproval: '已登记，仍需在 macOS 的登录项中允许自动打开。',
    openSettings: '打开登录项',
    unregister: '取消登记',
    tools: '选择已安装的可执行文件。新建 MCP 服务或修改命令时，同名命令将使用所选路径。已有服务保持原路径。',
    selected: '已关联',
    missing: '未找到可执行文件',
    remove: '移除关联',
    keepFiles: '移除「{{name}}」的路径关联？本机文件和已保存的 MCP 服务将保持不变。'
  },
  'zh-TW': {
    isolated: '隔離資料模式不會讀取或變更 macOS 登入項目。',
    unavailable: '無法使用登入項目，請從已簽署的應用程式開啟。',
    requiresApproval: '已登記，仍需在 macOS 的登入項目中允許自動開啟。',
    openSettings: '開啟登入項目',
    unregister: '取消登記',
    tools: '選擇已安裝的可執行檔。建立 MCP 服務或修改指令時，同名指令會使用所選路徑。現有服務保留原路徑。',
    selected: '已連結',
    missing: '找不到可執行檔',
    remove: '移除連結',
    keepFiles: '移除「{{name}}」的路徑連結？本機檔案和已儲存的 MCP 服務將維持不變。'
  },
  'en-US': {
    isolated: 'Isolated profiles do not read or change macOS login items.',
    unavailable: 'Login items are unavailable. Open the signed app to use this setting.',
    requiresApproval: 'Registered. Allow this app to open at login in macOS System Settings.',
    openSettings: 'Open Login Items',
    unregister: 'Unregister',
    tools:
      'Choose an installed executable. A matching command uses the selected path when you add an MCP service or change its command. Existing services keep their paths.',
    selected: 'Linked',
    missing: 'Executable not found',
    remove: 'Unlink',
    keepFiles: 'Unlink the path for {{name}}? Local files and saved MCP services will stay unchanged.'
  }
}

type ToolAction = { kind: 'inspect'; names: string[] } | { kind: 'add' } | { kind: 'remove' | 'resolve'; name: string }

function tools(action: ToolAction) {
  return invoke<ExternalTool[]>('external_tools', { action })
}

export async function resolveExecutable(command: string): Promise<string | undefined> {
  if (!command || command.includes('/')) return
  const [selected] = await tools({ kind: 'resolve', name: command })
  return selected?.path ?? undefined
}

export function install(bridge: Bridge) {
  const register = () => {
    for (const [locale, bundle] of Object.entries(messages)) i18n.addResourceBundle(locale, 'rsSystem', bundle)
  }
  if (i18n.isInitialized) register()
  else i18n.on('initialized', register)
  const api: SystemOptions = {
    login: (action) => invoke('login_item', { action }),
    inspect: (names) => tools({ kind: 'inspect', names }),
    async add() {
      const [item] = await tools({ kind: 'add' })
      if (item) bridge.emit('binary.availability_changed', undefined)
      return item
    },
    async remove(name) {
      await tools({ kind: 'remove', name })
      bridge.emit('binary.availability_changed', undefined)
    }
  }
  bridge.expose('rsSystemOptions', api)
  bridge.rpc('binary.get_tool_snapshots', async (names: string[]) => {
    const inventory = await api.inspect(names)
    return Object.fromEntries(
      inventory.map(({ name, path, available }) => {
        const snapshot: BinaryToolSnapshot = {
          name,
          availability: available && path ? { source: 'system', path } : { source: 'none' }
        }
        return [name, snapshot]
      })
    )
  })
}
