// Each job gets a fresh interpreter, virtual filesystem and module cache.
const evaluate = `
import base64, io, json, sys, warnings
from pyodide.code import eval_code_async
scope = {"__name__": "__main__", **json.loads(context)}
image = None
def capture(*args, **kwargs):
    global image
    with io.BytesIO() as buf, warnings.catch_warnings():
        warnings.filterwarnings("ignore", "The [xy] parameter as float was deprecated in Matplotlib 3.10")
        plt.savefig(buf, format="png")
        image = "data:image/png;base64," + base64.b64encode(buf.getvalue()).decode()
    plt.close()
if plotting:
    import matplotlib.pyplot as plt
    plt.show = capture
try:
    value = await eval_code_async(code, globals=scope)
    if plotting and plt.get_fignums():
        capture()
except ModuleNotFoundError as exc:
    exc.add_note("Python 沙盒只使用内置模块和随应用提供的 NumPy、Matplotlib、SymPy 及其依赖，无法在线安装其他包。")
    raise
finally:
    sys.stdout.flush()
    sys.stderr.flush()
`

self.onmessage = async ({ data: { code, context, indexURL }, ports: [reply] }) => {
  const chunks = []
  const output = { failed: false }
  const stdout = new TextDecoder()
  const stderr = new TextDecoder()
  let result
  let printed = false
  function writer(decoder) {
    return {
      write(bytes) {
        printed ||= decoder === stdout
        const text = decoder.decode(bytes, { stream: true })
        if (text) chunks.push(text)
        return bytes.byteLength
      }
    }
  }
  try {
    if (indexURL !== 'tauri://localhost/python/' && indexURL !== 'http://localhost:1420/python/') {
      throw new Error('Python 沙盒只能加载应用内的本地资源')
    }
    const { loadPyodide } = await import(indexURL + 'pyodide.mjs')
    const py = await loadPyodide({
      indexURL,
      packageBaseUrl: indexURL,
      jsglobals: Object.create(null),
      env: { MPLBACKEND: 'Agg' }
    })
    await py.loadPackagesFromImports(code, { messageCallback: () => {}, errorCallback: (e) => chunks.push(e + '\n') })
    // Pyodide's batched writer discards partial lines when the interpreter exits.
    py.setStdout(writer(stdout))
    py.setStderr(writer(stderr))
    py.globals.set('plotting', Boolean(py.loadedPackages.matplotlib))
    py.globals.set('code', code)
    py.globals.set('context', JSON.stringify(context))
    try {
      await py.runPythonAsync(evaluate)
      if (!printed) result = py.runPython('None if value is None else str(value)')
    } finally {
      // Keep a completed plt.show() even when a later line raises.
      const image = py.globals.get('image')
      if (typeof image === 'string' && image.startsWith('data:image/png;base64,')) output.image = image
    }
  } catch (error) {
    output.failed = true
    result = String(error)
  }
  const tail = stdout.decode() + stderr.decode()
  if (tail) chunks.push(tail)
  if (result != null) {
    if (chunks.length && !chunks.at(-1).endsWith('\n')) chunks.push('\n')
    chunks.push(result)
  }
  output.text = chunks.join('').trimEnd() || (output.image ? '已生成图像' : '执行完成，无文本输出')
  reply.postMessage(output)
}
