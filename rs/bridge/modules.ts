import type { Bridge } from './contract'

const modules = import.meta.glob<{ install?: (bridge: Bridge) => void }>(['./*/index.ts', '!./webkit/index.ts'], {
  eager: true
})

export function installModules(bridge: Bridge): void {
  const quick = document.documentElement.dataset.rsWindow === 'quick'
  for (const [path, module] of Object.entries(modules)) {
    if (quick && (path === './python/index.ts' || path === './notifications/index.ts')) continue
    module.install?.(bridge)
  }
}
