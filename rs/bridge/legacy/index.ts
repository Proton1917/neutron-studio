import type { Bridge } from '../contract'

// The native menu calls this after PopupHost has mounted. Startup must never open an old database.
export async function openLegacy(): Promise<void> {
  const returnTo = document.activeElement
  const { legacyPopup } = await import('./popup')
  return legacyPopup.show({ returnTo })
}

export function install(bridge: Bridge) {
  bridge.expose('legacy', { open: openLegacy })
}
