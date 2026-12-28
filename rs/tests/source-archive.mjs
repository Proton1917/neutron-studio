import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import {
  closeSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync
} from 'node:fs'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../../', import.meta.url))
const script = 'rs/scripts/source-archive.mjs'
const read = (path) => readFileSync(path, 'utf8')
const list = (archive) => execFileSync('/usr/bin/tar', ['-tzf', archive], { encoding: 'utf8' }).trimEnd().split('\n')

await test('源码包含原版渲染入口、工作区及桥接，解压后可独立重新归档', (t) => {
  const tmp = join(root, '.context/tmp')
  mkdirSync(tmp, { recursive: true })
  assert.equal(realpathSync(tmp), tmp)
  const work = mkdtempSync(join(tmp, '源码 归档-'))
  t.after(() => rmSync(work, { recursive: true }))
  const archive = join(work, 'test.tar.gz')
  const fd = openSync(archive, 'wx')
  try {
    execFileSync(process.execPath, [script, '--stdout'], { cwd: root, stdio: ['ignore', fd, 'inherit'] })
  } finally {
    closeSync(fd)
  }
  const entries = list(archive)
  const prefix = 'Neutron-Studio-RS-' + JSON.parse(read(join(root, 'rs/package.json'))).version + '-source'
  assert.equal(entries.length, new Set(entries).size)
  for (const item of entries) {
    assert.ok(item.startsWith(prefix + '/'), item)
    assert.doesNotMatch(item, /\/(?:\.\.|node_modules|target|dist|\.git|\.env[^/]*|\.npmrc|public\/python)(?:\/|$)/)
  }
  execFileSync('/usr/bin/tar', ['-xzf', archive, '-C', work])
  const cwd = join(work, prefix)
  const workspace = read(join(cwd, 'pnpm-workspace.yaml'))
  const patches = Array.from(workspace.matchAll(/: (patches\/\S+\.patch)$/gm), (match) => match[1])
  assert.ok(patches.length)
  for (const path of [
    '.node-version',
    'package.json',
    'pnpm-lock.yaml',
    ...patches,
    'vite.rs.config.ts',
    'config/tsconfig.web.json',
    'scripts/validation/postinstall.mjs',
    'src/main/data/services/utils/keysetCursor.ts',
    'src/main/data/services/utils/orderKey.ts',
    'src/main/i18n/locales/zh-cn.json',
    'src/renderer/utils/rsAvailability.ts',
    'src/renderer/windows/main/entryPoint.tsx',
    'src/shared/data/api/types.ts',
    'src/preload/globals.d.ts',
    'packages/ui/LICENSE',
    'packages/ui/src/styles/theme.css',
    'packages/file-preview/src/react.ts',
    'rs/tsconfig.renderer.json',
    'rs/bridge/entry.ts',
    'rs/bridge/runtime.test.ts',
    'rs/bridge/python/PyodideService.ts',
    'rs/bridge/contract.ts',
    'rs/core/src/store/legacy_import.rs',
    'rs/src-tauri/Info.plist',
    'src/renderer/hooks/useClientWeb.ts',
    'rs/index.html',
    'rs/Cargo.lock',
    'native/storage-ops/src/snippet.rs',
    'rs/package-lock.json',
    'rs/scripts/python.mjs',
    'rs/scripts/package-mac.zsh',
    'rs/src-tauri/tauri.conf.json',
    'rs/src-tauri/src/backup/v7-fixtures.mjs',
    'rs/bridge/cloudBackup/s3Fixture.mjs',
    'rs/bridge/files/docxLayout.ts',
    'packages/file-preview/src/plugins/word/docxRenderer.ts',
    'rs/tests/compare/fixtures/04.docx',
    'rs/tests/macos/renderer/__main__.py',
    'rs/tests/macos/renderer/fixtures/combined.ax',
    'rs/tests/macos/renderer/fixtures/model.ax',
    'rs/tests/macos/renderer/fixtures/search.ax',
    'rs/tests/rectangle.py'
  ])
    assert.ok(statSync(join(cwd, path)).size, path)

  const exercise = (file, ...args) =>
    execFileSync('python3', ['-B', 'rs/tests/macos/renderer/' + file, ...args], {
      cwd,
      encoding: 'utf8'
    })
  assert.equal(exercise('__main__.py', '--list').trim().split('\n').length, 188)
  for (const name of ['protocol_flows', 'library_flows', 'attachments']) exercise(name + '.py', '--check')

  // An extracted tree can itself be inside a Git worktree. Its own inventory must win.
  writeFileSync(join(cwd, '.context/env.sh'), 'local-only')
  writeFileSync(join(cwd, 'src/renderer/private.ts'), '')
  writeFileSync(join(cwd, 'rs/bridge/private.local.ts'), '')
  mkdirSync(join(cwd, 'rs/bridge/node_modules'))
  writeFileSync(join(cwd, 'rs/bridge/node_modules/not-source.ts'), '')
  execFileSync(process.execPath, [script], { cwd })
  const repack = join(cwd, '.context/release', prefix + '.tar.gz')
  assert.deepEqual(list(repack), entries)
  const env = execFileSync('/usr/bin/tar', ['-xOf', repack, prefix + '/.context/env.sh'], { encoding: 'utf8' })
  assert.doesNotMatch(env, /local-only|\/Users\//)
  const previous = statSync(repack).ino
  rmSync(join(cwd, patches[0]))
  const failed = spawnSync(process.execPath, [script], { cwd, encoding: 'utf8' })
  assert.equal(failed.status, 1)
  assert.ok(failed.stderr.includes(patches[0]))
  assert.equal(statSync(repack).ino, previous)
})
