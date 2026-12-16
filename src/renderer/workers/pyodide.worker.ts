/// <reference lib="webworker" />

import type * as Pyodide from 'pyodide'

import type { PyodideExecutionResult } from '@renderer/services/PyodideService'

const MATPLOTLIB_SHIM_CODE = `
def _neutron_setup():
    import os
    os.environ["MPLBACKEND"] = "AGG"
    import io
    import base64
    import matplotlib.pyplot as plt

    def show(*args, **kwargs):
        global pyodide_matplotlib_image
        fig = plt.gcf()
        buf = io.BytesIO()
        fig.savefig(buf, format='png')
        pyodide_matplotlib_image = "data:image/png;base64," + base64.b64encode(buf.getvalue()).decode('ascii')
        plt.close(fig)

    plt.show = show

_neutron_setup()
del _neutron_setup
`

async function initialize() {
  const url = import.meta.env.DEV
    ? new URL((await import('pyodide/pyodide.mjs?url')).default, self.location.href)
    : new URL('../pyodide/pyodide.mjs', self.location.href)
  const { loadPyodide, version }: typeof Pyodide = await import(/* @vite-ignore */ url.href)
  return loadPyodide({
    indexURL: new URL('.', url).href,
    packageBaseUrl: `https://cdn.jsdelivr.net/pyodide/v${version}/full/`
  })
}

function formatResult(result: any): string {
  try {
    const value = result?.toJs ? result.toJs({ create_pyproxies: false }) : result
    return typeof value === 'object' ? JSON.stringify(value, null, 2) : String(value)
  } catch (error) {
    return `Result formatting failed: ${String(error)}`
  }
}

let runtime: ReturnType<typeof initialize> | undefined

self.onmessage = async ({ data: { id, python, context } }) => {
  let pyodide
  try {
    pyodide = await (runtime ??= initialize())
  } catch (error) {
    self.postMessage({ id, error: `Pyodide initialization failed: ${String(error)}` })
    return
  }

  const stdout: string[] = []
  const stderr: string[] = []
  const globals = pyodide.toPy({})
  const output: PyodideExecutionResult = { text: '' }
  try {
    pyodide.setStdout({ batched: (line) => stdout.push(line) })
    pyodide.setStderr({ batched: (line) => stderr.push(line) })
    if (Object.keys(context).length > 0) {
      // 用 json.loads 将嵌套的 null 转成 Python None。
      globals.set('_neutron_context', JSON.stringify(context))
      pyodide.runPython("globals().update(__import__('json').loads(globals().pop('_neutron_context')))", { globals })
    }
    // 包加载进度不能占用脚本的标准输出，否则会遮住最后一个表达式的结果。
    await pyodide.loadPackagesFromImports(python, { messageCallback: (message) => console.debug(message) })
    if (python.includes('matplotlib')) {
      await pyodide.runPythonAsync(MATPLOTLIB_SHIM_CODE, { globals })
    }
    const result = await pyodide.runPythonAsync(python, { globals })
    try {
      if (!stdout.length && result != null) stdout.push(formatResult(result))
      const image = globals.get('pyodide_matplotlib_image')
      if (typeof image === 'string') output.image = image
    } finally {
      if (result instanceof pyodide.ffi.PyProxy) result.destroy()
    }
  } catch (error) {
    output.failed = true
    stderr.push(error instanceof Error ? error.message : String(error))
  } finally {
    globals.destroy()
  }
  output.text =
    [stdout.join('\n').trim(), stderr.join('\n').trim()].filter(Boolean).join('\n\n') ||
    'Execution completed with no output.'
  self.postMessage({ id, output })
}
