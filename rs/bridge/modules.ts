import type { Bridge } from './contract'

const modules = import.meta.glob<{ install?: (bridge: Bridge) => void }>(['./*/index.ts', '!./webkit/index.ts'], {
  eager: true
})

export function installModules(bridge: Bridge): void {
  for (const module of Object.values(modules)) module.install?.(bridge)
}
