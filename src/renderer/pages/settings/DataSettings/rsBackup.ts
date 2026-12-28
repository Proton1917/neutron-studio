export interface RecoveryPoint {
  id: string
  time: number
  size: number
}

export interface LegacyZipResult {
  topicId: string | null
  title?: string
  refreshFailed?: boolean
  imported: number
  existing: number
  messages: number
  attachments: number
  missingAttachments: number
}

export interface RsBackup {
  importLegacyZip(): Promise<LegacyZipResult | null>
  save(skipFiles: boolean): Promise<true | null>
  restore(id?: string): Promise<true | null>
  points(): Promise<RecoveryPoint[]>
}

export function rsBackup() {
  return (window.api as { rsBackup?: RsBackup })?.rsBackup
}
