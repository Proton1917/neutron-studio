import { invoke } from '@tauri-apps/api/core'

import type {
  MenuAnchor,
  NativePopupMenuItem,
  NativePopupMenuModel,
  NativePopupMenuResult
} from '@shared/types/command'
import { findCommandDefinition, type CommandId } from '@shared/utils/command'

import { adjustZoom, getPreference } from '../preferences'

const locations = new Set(['webcontents.context', 'chat.input.tools.context', 'chat.message.context', 'topic.context'])

type PopupItem =
  | { type: 'separator' }
  | { type: 'submenu'; label: string; enabled: boolean; children: PopupItem[] }
  | {
      type: 'item'
      label: string
      enabled: boolean
      checked?: boolean
      choice: number
      accelerator?: string
      toolTip?: string
    }

export function popupRequest(model: NativePopupMenuModel<CommandId>, anchor: MenuAnchor | undefined, zoom: number) {
  if (!locations.has(model.location) || !model.items.length) return
  const results: NativePopupMenuResult<CommandId>[] = []
  function convert(item: NativePopupMenuItem<CommandId>): PopupItem {
    if (item.type === 'separator') return item
    if (item.type === 'submenu')
      return {
        type: 'submenu',
        label: item.label,
        enabled: item.enabled,
        children: item.children.map(convert)
      }
    if (item.type === 'command' && !findCommandDefinition(item.command)) throw new Error('未知菜单命令。')
    const choice = results.length
    results.push(item.type === 'command' ? { type: 'command', command: item.command } : { type: 'custom', id: item.id })
    return {
      type: 'item',
      choice,
      label: item.label,
      enabled: item.enabled !== false,
      checked: item.checked,
      toolTip: item.type === 'custom' ? item.toolTip : undefined,
      accelerator: item.accelerator?.replace('CommandOrControl', 'CmdOrCtrl')
    }
  }
  const point =
    anchor?.x !== undefined && anchor.y !== undefined
      ? { x: Math.round(anchor.x * zoom), y: Math.round(anchor.y * zoom) }
      : null
  return { args: { items: model.items.map(convert), point }, results }
}

export function mainAction(command: string, open: (path: string) => void) {
  switch (command) {
    case 'app.settings.open':
      open('/settings/provider')
      return true
    case 'app.zoom.in':
      return adjustZoom(0.1)
    case 'app.zoom.out':
      return adjustZoom(-0.1)
    case 'app.zoom.reset':
      return adjustZoom(0, true)
    default:
      return undefined
  }
}

export function popupHandler(open: (path: string) => void) {
  return async (model: NativePopupMenuModel<CommandId>, anchor?: MenuAnchor) => {
    const request = popupRequest(model, anchor, getPreference('app.zoom_factor'))
    if (!request) return
    const index = await invoke<number | null>('desktop_popup', request.args)
    if (index === null) return
    const choice = request.results[index]
    if (choice?.type === 'command') {
      const executed = mainAction(choice.command, open)
      if (executed) {
        await executed
        return
      }
    }
    return choice
  }
}
