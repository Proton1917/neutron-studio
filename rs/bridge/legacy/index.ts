import { registerImportMessages } from '../../src/legacy/importMessages'
import type { Bridge } from '../contract'

let currentBridge: Bridge

// The native menu calls this after PopupHost has mounted. Startup must never open an old database.
export async function openLegacy(): Promise<void> {
  const returnTo = document.activeElement
  const { legacyPopup } = await import('./popup')
  return legacyPopup.show({ returnTo, bridge: currentBridge })
}

export function install(bridge: Bridge) {
  currentBridge = bridge
  registerImportMessages()
  bridge.expose('legacy', { open: openLegacy })
}
