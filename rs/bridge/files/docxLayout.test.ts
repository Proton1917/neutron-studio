// @vitest-environment jsdom
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import JSZip from 'jszip'
import { afterEach, expect, test, vi } from 'vitest'

import { renderDocxLayout } from './docxLayout'
import { compose } from './docxPage'

const file = readFileSync(resolve(import.meta.dirname, '../../tests/compare/fixtures/04.docx'))
const data = file.toString('base64')
async function addToStory(xml: string) {
  const zip = await JSZip.loadAsync(file)
  const text = await zip.file('word/document.xml')!.async('string')
  zip.file('word/document.xml', text.replace('<w:sectPr>', xml + '<w:sectPr>'))
  return zip.generateAsync({ type: 'uint8array' })
}

afterEach(() => {
  clearMocks()
  vi.unstubAllGlobals()
})

test('requires native validation before parsing and can cancel without any document access', async () => {
  const native = vi.fn(() => {
    throw 'DOCX 包含不安全的路径、宏、嵌入对象或外部资源。'
  })
  mockIPC(native)
  const stop = new AbortController()
  stop.abort()
  await expect(renderDocxLayout(data, 'pdf', stop.signal)).rejects.toMatchObject({ name: 'AbortError' })
  expect(native).not.toHaveBeenCalled()
  await expect(renderDocxLayout(data, 'images')).rejects.toThrow('外部资源')
  expect(native).toHaveBeenCalledWith('docx_read', { data, extract: false })
})

test('keeps source page geometry, table cells, explicit breaks and structured OMML', async () => {
  const run = (v: string) => '<m:r><m:t>' + v + '</m:t></m:r>'
  const xml = await addToStory(`<w:p><w:r><w:br w:type="page"/></w:r></w:p>
    <w:p><m:oMath><m:f><m:num><m:sSubSup><m:e>${run('x')}</m:e><m:sub>${run('i')}</m:sub>
    <m:sup>${run('2')}</m:sup></m:sSubSup></m:num><m:den><m:rad><m:e>${run('5')}</m:e>
    </m:rad></m:den></m:f></m:oMath></w:p>`)
  const { sections } = await compose(xml)
  expect(sections).toHaveLength(2)
  expect(sections[0].style.width).toBe('595.3pt')
  expect(sections[0].style.height).toBe('841.9pt')
  expect(Array.from(sections[0].querySelectorAll('td'), (cell) => cell.textContent)).toEqual(['排列数', '120'])
  expect(sections[0].querySelector('math')?.textContent).toBe('5!=120')
  expect(sections[1].querySelector('math mfrac msubsup')?.textContent).toBe('xi2')
  expect(sections[1].querySelector('math mfrac msqrt')?.textContent).toBe('5')
})

test('retains direct paragraph pagination instructions and removes active links', async () => {
  const xml = await addToStory(`<w:p><w:pPr><w:pageBreakBefore/><w:keepLines/></w:pPr>
    <w:hyperlink w:anchor="end"><w:r><w:t>下一页</w:t></w:r></w:hyperlink></w:p>`)
  const { body } = await compose(xml)
  const text = body.querySelector('a')!
  expect(text.textContent).toBe('下一页')
  expect(text.hasAttribute('href')).toBe(false)
  expect(text.closest('p')?.style.breakBefore).toBe('column')
  expect(text.closest('p')?.style.breakInside).toBe('avoid')
})

test('rejects missing pictures and unsupported equations instead of dropping them', async () => {
  const fetch = vi.fn()
  vi.stubGlobal('fetch', fetch)
  await expect(compose(await addToStory('<w:p><w:r><w:drawing><w:blip/></w:drawing></w:r></w:p>'))).rejects.toThrow(
    '图片'
  )
  await expect(compose(await addToStory('<w:p><m:oMath><m:unsupported/></m:oMath></w:p>'))).rejects.toThrow('公式')
  expect(fetch).not.toHaveBeenCalled()
})

test('rejects non-hex symbol runs before docx-preview can interpret them as HTML', async () => {
  const symbol = '<w:p><w:r><w:sym w:char="0041;&lt;span&gt;"/></w:r></w:p>'
  await expect(compose(await addToStory(symbol))).rejects.toThrow('外部资源')
})

test('limits page count before any raster allocation and removes staging DOM on layout failure', async () => {
  mockIPC(() => '')
  const many = await addToStory('<w:p><w:r><w:br w:type="page"/></w:r></w:p>'.repeat(100))
  await expect(renderDocxLayout(Buffer.from(many).toString('base64'), 'images')).rejects.toThrow('100 页')
  const before = document.body.childElementCount
  // jsdom has no layout engine, so this must visibly fail rather than create phantom pages.
  await expect(renderDocxLayout(data, 'images')).rejects.toThrow('正文范围')
  expect(document.body.childElementCount).toBe(before)
})
