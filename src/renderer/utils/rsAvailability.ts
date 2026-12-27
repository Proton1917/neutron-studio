export type RsFeature =
  | 'voice'
  | 'knowledge'
  | 'ocr'
  | 'documents'
  | 'gateway'
  | 'pairing'
  | 'localModels'
  | 'clipboard'
  | 'dependencies'
  | 'systemOptions'
  | 'cdp'
  | 'dataManagement'
  | 'backup'

// Only RS supplies this bridge. Electron continues to use its own service and device checks.
export function rsUnavailable(feature: RsFeature): string | undefined {
  if (typeof window === 'undefined') return
  const api = window.api as { rsUnavailable?: (key: RsFeature) => string } | undefined
  return api?.rsUnavailable?.(feature)
}
