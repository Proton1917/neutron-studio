import type { ArchiveEntry } from '@shared/data/api/schemas/archives'

interface Result {
  deletedCount: number
  reclaimed: boolean
  retainedReferencedFileCount: number
}
interface ArchiveSource {
  list: () => Promise<ArchiveEntry[]>
  erase: (ids: string[]) => Promise<Result>
}
type ExternalDomain = 'files' | 'paintings'
const domains = new Map<ExternalDomain, ArchiveSource>()

export function registerArchiveDomain(
  domain: ExternalDomain,
  list: ArchiveSource['list'],
  erase: ArchiveSource['erase']
) {
  domains.set(domain, { list, erase })
}

export async function otherArchives(domain?: string) {
  const rows = await Promise.all(
    [...domains.entries()].filter(([type]) => !domain || domain === type).map(([, source]) => source.list())
  )
  return rows.flat()
}

export async function purgeExtra(entries: ArchiveEntry[]): Promise<Result> {
  const result: Result = { deletedCount: 0, reclaimed: false, retainedReferencedFileCount: 0 }
  for (const [domain, source] of domains) {
    const ids = entries.filter((item) => item.domain === domain).map((item) => item.entityId)
    if (!ids.length) continue
    const current = await source.erase(ids)
    result.deletedCount += current.deletedCount
    result.reclaimed ||= current.reclaimed
    result.retainedReferencedFileCount += current.retainedReferencedFileCount
  }
  return result
}
