import { execFileSync } from 'node:child_process'
import {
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
  '**/AGENTS.override.md',
  'packages/ui/src/styles/theme.css'
]

// Preserve paths used by Vite, actool and the legacy database and compaction tests.
const files = [
  'LICENSE',
  'README.md',
  'docs/DESIGN.md',
  'rs/.gitignore',
  'rs/index.html',
  'rs/tsconfig.json',
  'rs/vite.config.ts',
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
  'rs/tests/compare/fixtures/03.pdf',
  ...globSync(
    [
      'rs/README.md',
      'rs/src/**/*.{ts,tsx,js,mjs,css}',
      'rs/core/{src,tests}/**/*.{rs,sql,py}',
      'rs/src-tauri/src/**/*.rs',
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
  ...layers.map((file) => icon + '/Assets/' + file),
  'packages/ui/LICENSE',
  ...globSync('packages/ui/licenses/*.txt'),
  ...globSync('packages/ui/src/styles/**/*.css', { exclude }),
  ...['claude', 'deepseek', 'grok', 'openai'].map((name) => 'packages/ui/icons/models/light/' + name + '.svg'),
  ...['anthropic', 'deepseek', 'grok', 'openai', 'openrouter'].map(
    (name) => 'packages/ui/icons/providers/light/' + name + '.svg'
  ),
  ...['font', 'mac-materials', 'resource-navigation'].map((name) => 'src/renderer/assets/styles/' + name + '.css'),
  'src/renderer/components/layout/GlassSelection.css',
  'src/renderer/components/ModelSelector/ModelSelector.css',
  'src/renderer/components/chat/messages/blocks/ThinkingEffect.css',
  'src/renderer/utils/message/reasoningLines.ts'
]
  .map(sourceFile)
  .sort()

const name = 'Neutron-Studio-RS-' + version + '-source'
const destination = resolve('.context/release')
for (const dir of ['.context', destination]) {
  mkdirSync(dir, { recursive: true })
  if (!lstatSync(dir).isDirectory()) throw new Error('交付目录不能是符号链接。')
}
const archive = destination + '/' + name + '.tar.gz'
const staging = mkdtempSync(destination + '/.source-')
const bundle = staging + '/source.tar.gz'
try {
  // The acceptance scripts expect this path. Never archive the builder's own environment.
  mkdirSync(staging + '/.context')
  writeFileSync(
    staging + '/.context/env.sh',
    `#!/bin/zsh
export RS_ROOT="\${0:A:h:h}"
export TMPDIR="$RS_ROOT/.context/tmp"
export TMP="$TMPDIR" TEMP="$TMPDIR" PYTHONDONTWRITEBYTECODE=1
export npm_config_cache="$RS_ROOT/.context/rs-npm" CARGO_HOME="$RS_ROOT/.context/rs-cargo"
mkdir -p "$TMPDIR" "$RS_ROOT/.context/rs-notes"
`
  )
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
      ...files,
      '-C',
      staging,
      '.context/env.sh'
    ],
    { stdio: 'inherit' }
  )
  renameSync(bundle, archive)
  process.stdout.write('已打包 ' + (files.length + 1) + ' 个源码及资源文件。\n' + archive + '\n')
} finally {
  rmSync(staging, { recursive: true, force: true })
}
