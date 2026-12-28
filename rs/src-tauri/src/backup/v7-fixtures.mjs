import { createWriteStream } from 'node:fs'
import { mkdir, readFile, realpath, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { finished } from 'node:stream/promises'

import { ZipArchive } from 'archiver'

const root = path.resolve(import.meta.dirname, '../../../..')
const scratch = await realpath(process.argv[2])
if (
  path.dirname(scratch) !== (await realpath(path.join(root, '.context/tmp'))) ||
  !path.basename(scratch).startsWith('v7-')
) {
  throw new Error('Use a fresh v7 fixture directory')
}

const text = '从备份读取的受管附件'
const id = '7d5aa3bc-228d-408e-bb63-12494ee59bd7'
const full = path.join(scratch, 'full')
const slim = path.join(scratch, 'slim')
const storage = path.join(full, 'Data/Files')
for (const dir of [storage, path.join(full, 'IndexedDB'), path.join(full, 'Local Storage'), path.join(slim, 'Data')]) {
  await mkdir(dir, { recursive: true, mode: 0o700 })
}

const migrations = path.join(root, 'migrations/sqlite-drizzle')
const db = new DatabaseSync(path.join(full, 'Data/cherrystudio.sqlite'))
db.exec('PRAGMA temp_store=MEMORY; PRAGMA foreign_keys=OFF; BEGIN;')
const journal = JSON.parse(await readFile(path.join(migrations, 'meta/_journal.json'), 'utf8'))
for (const entry of journal.entries) db.exec(await readFile(path.join(migrations, entry.tag + '.sql'), 'utf8'))
db.exec('COMMIT; PRAGMA foreign_keys=ON;')
db.exec(await readFile(path.join(root, 'rs/core/src/legacy/fixture.sql'), 'utf8'))
db.prepare(`INSERT INTO file_entry(id,origin,name,ext,size,cleanup_policy,created_at,updated_at)
  VALUES(?,'internal','排列','txt',?,'delete_when_unreferenced',1,1)`).run(id, Buffer.byteLength(text))
db.prepare(`INSERT INTO chat_message_file_ref(id,file_entry_id,source_id,role,created_at,updated_at)
  VALUES('ref',?,'question','attachment',1,1)`).run(id)
db.prepare(`UPDATE message SET data=? WHERE id='question'`).run(
  JSON.stringify({
    parts: [
      { type: 'text', text: '矩形覆盖最少几个？' },
      { type: 'file', filename: '排列.txt', mediaType: 'text/plain', providerMetadata: { cherry: { fileEntryId: id } } }
    ]
  })
)
db.prepare('UPDATE assistant SET settings=?').run(JSON.stringify({ mcpMode: 'auto', apiKey: 'DISCARD_SETTINGS' }))
db.close()

const database = await readFile(path.join(full, 'Data/cherrystudio.sqlite'))
await writeFile(path.join(slim, 'Data/cherrystudio.sqlite'), database)
await writeFile(path.join(storage, id + '.txt'), text)
await writeFile(path.join(full, 'IndexedDB', 'browser.db'), 'DISCARD_BROWSER')
await writeFile(path.join(full, 'Local Storage', 'OLD'), 'DISCARD_BROWSER')
await writeFile(path.join(full, 'Data', 'private.config'), 'DISCARD_CONFIG')

function manifest(slimBackup) {
  return {
    version: 7,
    timestamp: Date.now(),
    appName: 'Cherry Studio',
    appVersion: '2.3.5',
    platform: 'darwin',
    arch: 'arm64',
    resources: {
      database: false,
      cache: true,
      indexedDB: !slimBackup,
      localStorage: !slimBackup,
      appClaude: false,
      data: true
    }
  }
}
for (const dir of [full, slim]) {
  await writeFile(path.join(dir, 'metadata.json'), JSON.stringify(manifest(dir === slim), null, 2))
  await writeFile(path.join(dir, 'cache.json'), JSON.stringify({ value: 'DISCARD_CACHE' }))
}

async function archive(name, writer, extra = {}) {
  const out = createWriteStream(path.join(scratch, name + '.zip'), { flags: 'wx', mode: 0o600 })
  const zip = new ZipArchive({ zlib: { level: 1 }, zip64: true, ...extra })
  zip.on('warning', (err) => {
    throw err
  })
  zip.pipe(out)
  writer(zip)
  await zip.finalize()
  await finished(out)
}
await archive('full', (zip) => zip.directory(full, false))
await archive('slim', (zip) => zip.directory(slim, false))
await archive('zip64', (zip) => zip.directory(full, false), { forceZip64: true })
for (const mode of ['version', 'fake', 'missing', 'corrupt', 'link', 'oversize', 'duplicate', 'traversal']) {
  await archive(mode, (zip) => {
    const metadata = manifest(true)
    if (mode === 'version') metadata.version = 6
    if (mode === 'fake') metadata.appName = 'Other'
    zip.append(JSON.stringify(metadata), { name: 'metadata.json' })
    if (mode !== 'missing') zip.append('{}', { name: 'cache.json' })
    zip.append(mode === 'corrupt' ? Buffer.alloc(1024, 0x20) : database, { name: 'Data/cherrystudio.sqlite' })
    if (mode === 'link') zip.symlink('Data/file', '../outside')
    if (mode === 'oversize') zip.append(Buffer.alloc(24 * 1024 * 1024), { name: 'Data/repeated' })
    if (mode === 'duplicate') zip.append('{}', { name: 'METADATA.JSON' })
    if (mode === 'traversal') zip.append('ignored', { name: 'Data/xx/outside' })
  })
}
const danger = path.join(scratch, 'traversal.zip')
const bytes = await readFile(danger)
for (let offset = bytes.indexOf('Data/xx/'); offset >= 0; offset = bytes.indexOf('Data/xx/', offset + 8))
  bytes.write('Data/../', offset)
await writeFile(danger, bytes)

// A valid ZIP and readable SQLite file can still fail while converting a conversation.
const broken = new DatabaseSync(path.join(slim, 'Data/cherrystudio.sqlite'))
broken.exec("UPDATE topic SET created_at=9223372036854775807 WHERE id='topic'")
broken.close()
await archive('unreadable-topic', (zip) => zip.directory(slim, false))
