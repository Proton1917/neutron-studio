export interface RecoveryPoint {
  id: string
  time: number
  size: number
}

export interface RsBackup {
  save(skipFiles: boolean): Promise<true | null>
  restore(id?: string): Promise<true | null>
  points(): Promise<RecoveryPoint[]>
}

export function rsBackup() {
  return (window.api as { rsBackup?: RsBackup })?.rsBackup
}
