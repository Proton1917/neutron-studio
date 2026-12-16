const { execFileSync } = require('node:child_process')
const { copyFileSync, mkdirSync, renameSync } = require('node:fs')
const path = require('node:path')

const sourceFiles = [
  __filename,
  ...['Cargo.toml', 'Cargo.lock', 'build.rs', 'src/lib.rs'].map((file) => path.join(__dirname, file))
]

function buildPythonScheduler({ platform = process.platform, arch = process.arch } = {}) {
  const cpu = { arm64: 'aarch64', x64: 'x86_64' }[arch]
  const target = { darwin: 'apple-darwin', win32: 'pc-windows-msvc', linux: 'unknown-linux-gnu' }[platform]
  if (platform !== process.platform || !cpu || !target) {
    throw new Error(`Unsupported Python scheduler build target: ${platform}-${arch}`)
  }
  const triple = `${cpu}-${target}`
  const targetDir = path.join(__dirname, 'target')
  execFileSync('cargo', ['build', '--release', '--locked', '--target', triple, '--target-dir', targetDir], {
    cwd: __dirname,
    stdio: 'inherit'
  })
  const extension = { darwin: 'dylib', win32: 'dll', linux: 'so' }[platform]
  const library = `${platform === 'win32' ? '' : 'lib'}neutron_python_scheduler.${extension}`
  const directory = path.resolve(__dirname, '../../resources/binaries', `${platform}-${arch}`)
  mkdirSync(directory, { recursive: true })
  const destination = path.join(directory, 'python-scheduler.node')
  const temporary = path.join(targetDir, `python-scheduler-${process.pid}.node`)
  copyFileSync(path.join(targetDir, triple, 'release', library), temporary)
  renameSync(temporary, destination)
  return destination
}

module.exports = { buildPythonScheduler, sourceFiles }
if (require.main === module) buildPythonScheduler({ arch: process.argv[2] ?? process.arch })
