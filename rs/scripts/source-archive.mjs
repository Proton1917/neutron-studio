import { execFileSync } from 'node:child_process'
import {
  existsSync,
  globSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync
} from 'node:fs'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

process.chdir(fileURLToPath(new URL('../../', import.meta.url)))
const stdout = process.argv[2] === '--stdout'
if (process.argv.length !== (stdout ? 3 : 2) || (stdout && process.stdout.isTTY)) {
  throw new Error('用法为 node rs/scripts/source-archive.mjs [--stdout > 源码.tar.gz]')
}

function sourceFile(file) {
  if (realpathSync(file) !== process.cwd() + '/' + file || !lstatSync(file).isFile()) {
    throw new Error('源码文件不能是链接或特殊文件：' + file)
  }
  return file
}

const { version } = JSON.parse(readFileSync(sourceFile('rs/package.json'), 'utf8'))
if (!/^[\w.+-]+$/.test(version)) throw new Error('版本号不能用作文件名。')
const migrations = 'migrations/sqlite-drizzle'
const journal = migrations + '/meta/_journal.json'
const { entries } = JSON.parse(readFileSync(sourceFile(journal), 'utf8'))
const icon = 'build/NeutronGlass.icon'
const { groups } = JSON.parse(readFileSync(sourceFile(icon + '/icon.json'), 'utf8'))
const layers = groups.flatMap((group) => group.layers.map((layer) => layer['image-name']))
const exclude = [
  '**/{node_modules,target,dist,out,coverage,logs,local,test-results,playwright-report}/**',
  '**/*.local.*',
  '**/*.log.*',
  '**/AGENTS.override.md'
]

// Repacking an extracted tree must not consult an unrelated parent Git repository.
const trees = [
  'src/renderer',
  'src/shared',
  'src/preload',
  'src/main/i18n/locales',
  'packages',
  'patches',
  'resources/data',
  'scripts/ui-contract',
  'tests/__mocks__'
]
const inventory = '.context/renderer-files.json'
const renderer = existsSync('.git')
  ? execFileSync('git', ['ls-files', '-z', '--', ...trees], { encoding: 'utf8' })
      .split('\0')
      .filter(Boolean)
  : JSON.parse(readFileSync(sourceFile(inventory), 'utf8'))
// The RS compatibility module lives beside the original renderer, even before it is staged.
const availability = 'src/renderer/utils/rsAvailability.ts'
if (!renderer.includes(availability)) renderer.push(availability)
const proDetails = 'src/renderer/components/chat/messages/frame/MessageProDetails.tsx'
if (!renderer.includes(proDetails)) renderer.push(proDetails)
const localPath =
  /(?:^|\/)(?:\.env(?:\.[^/]*)?|\.npmrc|\.git|\.context|\.cache|node_modules|target|dist|local|coverage|logs)(?:\/|$)/i
const localFile = /\.(?:local\..*|pem|key|p12|pfx|log|sqlite3?|db|whl)$/i
for (const file of renderer) {
  if (!trees.some((tree) => file.startsWith(tree + '/')) || localPath.test(file) || localFile.test(file)) {
    throw new Error('原版源码清单含非交付路径：' + file)
  }
}

const files = [
  '.gitignore',
  'LICENSE',
  'README.md',
  'docs/DESIGN.md',
  '.node-version',
  'package.json',
  'pnpm-lock.yaml',
  'pnpm-workspace.yaml',
  'tsconfig.json',
  'vite.rs.config.ts',
  'scripts/validation/postinstall.mjs',
  ...renderer,
  'src/main/data/services/utils/orderKey.ts',
  'src/main/data/services/utils/keysetCursor.ts',
  // Original renderer tests load these helpers and the shared Vitest config.
  'config/tsconfig.web.json',
  'config/tsconfig.node.json',
  'config/vitest.config.ts',
  'tests/renderer.setup.ts',
  'tests/file-preview.setup.ts',
  'electron.vite.config.ts',
  'src/main/ai/utils/serializeError.ts',
  'src/main/ai/voice/playbackState.ts',
  'src/main/ai/voice/VoiceRuntimeError.ts',
  'scripts/build/checkChunkExports.ts',
  'scripts/build/checkReleaseNotes.ts',
  'config/electron-builder.yml',
  'resources/cherry-studio/release-history.json',
  'native/external-app/build.cjs',
  'native/pro-mode/build.cjs',
  'native/python-scheduler/build.cjs',
  'native/storage-ops/src/snippet.rs',
  'rs/.gitignore',
  'rs/scripts/environment.zsh',
  'rs/index.html',
  'rs/tsconfig.json',
  'rs/tsconfig.renderer.json',
  'rs/package.json',
  'rs/package-lock.json',
  'rs/Cargo.toml',
  'rs/Cargo.lock',
  'rs/scripts/source-archive.mjs',
  'rs/scripts/python.mjs',
  'rs/scripts/check-app.zsh',
  'rs/scripts/package-mac.zsh',
  'rs/core/Cargo.toml',
  'rs/core/src/chat/openrouterEncryptedReasoning.sse',
  'rs/src-tauri/Cargo.toml',
  'rs/src-tauri/build.rs',
  'rs/src-tauri/tauri.conf.json',
  'rs/src-tauri/Info.plist',
  'rs/src-tauri/src/backup/v7-fixtures.mjs',
  'rs/tests/compare/fixtures/03.pdf',
  'rs/tests/compare/fixtures/04.docx',
  'rs/tests/macos/renderer/fixtures/combined.ax',
  'rs/tests/macos/renderer/fixtures/model.ax',
  'rs/tests/macos/renderer/fixtures/search.ax',
  ...globSync(
    [
      'rs/README.md',
      'rs/{bridge,src}/**/*.{ts,tsx,js,mjs,css,svg}',
      'rs/core/{src,tests}/**/*.{rs,sql,py}',
      'rs/src-tauri/src/**/*.rs',
      'rs/src-tauri/examples/*.rs',
      'rs/src-tauri/capabilities/*.json',
      'rs/tests/**/*.{py,swift,mjs,html,md}'
    ],
    { exclude }
  ),
  journal,
  ...entries.map(({ tag }) => migrations + '/' + tag + '.sql'),
  'build/icon.icns',
  'build/icon.png',
  'build/icons/128x128.png',
  icon + '/icon.json',
  ...layers.map((file) => icon + '/Assets/' + file)
]
  .map(sourceFile)
  .sort()
for (const file of [
  'src/renderer/windows/main/entryPoint.tsx',
  'src/renderer/windows/main/index.html',
  'packages/ui/src/styles/theme.css',
  'rs/bridge/entry.ts',
  'rs/bridge/contract.ts',
  'rs/bridge/modules.ts',
  'rs/bridge/runtime.ts',
  'rs/bridge/python/PyodideService.ts'
]) {
  if (!files.includes(file)) throw new Error('缺少渲染入口或资源：' + file)
}

const name = 'Neutron-Studio-RS-' + version + '-source'
const destination = resolve(stdout ? '.context/tmp' : '.context/release')
for (const dir of ['.context', destination]) {
  mkdirSync(dir, { recursive: true })
  if (!lstatSync(dir).isDirectory()) throw new Error('交付目录不能是符号链接。')
}
const archive = destination + '/' + name + '.tar.gz'
const staging = mkdtempSync(destination + '/.source-')
const bundle = stdout ? '-' : staging + '/source.tar.gz'
try {
  // The acceptance scripts expect this path. Never archive the builder's own environment.
  mkdirSync(staging + '/.context')
  writeFileSync(staging + '/' + inventory, JSON.stringify(renderer))
  writeFileSync(staging + '/.context/env.sh', '#!/bin/zsh\nsource "${0:A:h:h}/rs/scripts/environment.zsh"\n')
  // bsdtar applies a leading -C to the entire stdin list unless a file argument precedes it.
  const [first, ...rest] = files
  execFileSync(
    '/usr/bin/tar',
    [
      '-czf',
      bundle,
      '--format',
      'ustar',
      '--uid',
      '0',
      '--gid',
      '0',
      '--uname',
      'root',
      '--gname',
      'wheel',
      '--no-mac-metadata',
      '--no-acls',
      '--no-xattrs',
      '--no-recursion',
      '-s',
      ',^,' + name + '/,',
      '--null',
      '-T',
      '-',
      first,
      '-C',
      staging,
      '.context/env.sh',
      inventory
    ],
    { input: rest.join('\0') + '\0', stdio: ['pipe', 'inherit', 'inherit'] }
  )
  if (!stdout) {
    renameSync(bundle, archive)
    process.stdout.write('已打包 ' + (files.length + 2) + ' 个源码及资源文件。\n' + archive + '\n')
  }
} finally {
  rmSync(staging, { recursive: true, force: true })
}
