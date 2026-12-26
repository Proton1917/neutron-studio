import { spawnSync } from 'node:child_process'
import { copyFileSync, lstatSync, mkdirSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'

const require = createRequire(import.meta.url)
const target = new URL('../public/python/', import.meta.url)
mkdirSync(target, { recursive: true })
for (const name of ['pyodide.mjs', 'pyodide.asm.mjs', 'pyodide.asm.wasm', 'python_stdlib.zip']) {
  copyFileSync(require.resolve('pyodide/' + name), new URL(name, target))
}

const { version } = require('pyodide/package.json')
const { info, packages } = require('pyodide/pyodide-lock.json')
const pending = new Set(['numpy', 'matplotlib', 'sympy'])
const bundled = {}
for (const name of pending) {
  const { file_name, depends, sha256 } = packages[name]
  bundled[name] = packages[name]
  for (const dep of depends) pending.add(dep)
  const dest = new URL(file_name, target)
  const cached = lstatSync(dest, { throwIfNoEntry: false })
  if (cached) {
    if (!cached.isFile()) throw new Error(`Python 包缓存不是常规文件：${file_name}`)
    // Only list the archive directory. Pyodide checks integrity when loading the wheel.
    const metadata = file_name.split('-').slice(0, 2).join('-') + '.dist-info/WHEEL'
    const zip = spawnSync('unzip', ['-Z', '-1', fileURLToPath(dest), metadata], { stdio: 'ignore' })
    if (zip.error) throw zip.error
    if (zip.status === 0) continue
  }
  if (process.env.npm_config_offline === 'true') throw new Error(`Python 离线包缺失或损坏：${file_name}`)
  const response = await fetch(`https://cdn.jsdelivr.net/pyodide/v${version}/full/${file_name}`, {
    integrity: 'sha256-' + Buffer.from(sha256, 'hex').toString('base64'),
    signal: AbortSignal.timeout(90000)
  })
  if (!response.ok) throw new Error(`${file_name}: HTTP ${response.status}`)
  const staging = new URL(`../../.context/tmp/${file_name}.${process.pid}`, import.meta.url)
  mkdirSync(new URL('.', staging), { recursive: true })
  try {
    writeFileSync(staging, new Uint8Array(await response.arrayBuffer()))
    renameSync(staging, dest)
  } finally {
    rmSync(staging, { force: true })
  }
}

// Optional imports must not trigger requests for packages that are absent from the app.
writeFileSync(new URL('pyodide-lock.json', target), JSON.stringify({ info, packages: bundled }))
