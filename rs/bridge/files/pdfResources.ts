// Resolve only files bundled by Vite. PDF-provided names must never become fetch paths.
const urls = import.meta.glob<string>(
  ['../../../node_modules/pdfjs-dist/cmaps/*.bcmap', '../../../node_modules/pdfjs-dist/standard_fonts/*.{ttf,pfb}'],
  { eager: true, query: '?url&no-inline', import: 'default', exhaustive: true }
)

export async function readPdfResource({ kind, name }: { kind: 'cmap' | 'standard_font'; name: string }) {
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(name)) throw new Error('PDF 字体名称无效。')
  const resource = kind === 'cmap' ? 'cmaps/' + name + '.bcmap' : 'standard_fonts/' + name
  const url = urls['../../../node_modules/pdfjs-dist/' + resource]
  if (!url) throw new Error('未找到 PDF 内置资源。')
  const response = await fetch(url)
  if (!response.ok) throw new Error('无法加载 PDF 内置资源。')
  const content = new Uint8Array(await response.arrayBuffer())
  if (content.length > 1024 * 1024) throw new Error('PDF 内置资源超过读取上限。')
  return { content }
}
