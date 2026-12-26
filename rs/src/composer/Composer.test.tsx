// @vitest-environment jsdom
import { File } from 'node:buffer'

import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeAll, expect, test, vi } from 'vitest'

import type { ModelConfig } from '../types'
import { Composer, type ComposerHandle, type ComposerProps } from './Composer'

const flash: ModelConfig = {
  id: 'flash',
  name: 'Flash',
  protocol: 'openRouter',
  endpoint: 'https://example.invalid',
  model: 'deepseek/deepseek-v4.1-flash-1214',
  effort: null,
  temperature: null,
  provider: null,
  maxTokens: null,
  contextWindow: null,
  tools: true,
  vision: false,
  pdf: false,
  retries: 0,
  maxToolRounds: 100
}
const astra: ModelConfig = {
  ...flash,
  id: 'astra',
  name: 'Astra',
  protocol: 'responses',
  model: 'gpt-6.3-astra',
  effort: 'pro',
  vision: true,
  pdf: true
}
const props = {
  topicId: 'a',
  models: [flash, astra],
  defaultModelId: 'flash',
  busy: false,
  onStop() {},
  onSettings() {}
}

beforeAll(() => {
  // jsdom lacks native resize observations and modal presentation.
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    }
  )
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true
  }
  HTMLDialogElement.prototype.close = function () {
    this.open = false
  }
})
afterEach(() => {
  cleanup()
  clearMocks()
})

test('新话题可以直接输入，弹窗、重命名、归档和侧栏输入保留焦点', () => {
  const view = (topicId: string, disabled = false, modal = false, rename = false) => (
    <>
      <input aria-label="搜索对话" />
      {modal && <dialog open>设置</dialog>}
      {rename && (
        <div className="library-row">
          <input aria-label="编辑对话名" autoFocus />
        </div>
      )}
      <Composer {...props} topicId={topicId} disabled={disabled} onSend={async () => {}} />
    </>
  )
  const { rerender } = render(view('a'))
  const field = () => screen.getByLabelText('消息')
  expect(document.activeElement).toBe(field())
  rerender(view('b'))
  expect(document.activeElement).toBe(field())
  rerender(view('c', true))
  expect(document.activeElement).not.toBe(field())
  rerender(view('d', false, true))
  expect(document.activeElement).not.toBe(field())
  rerender(view('e', false, false, true))
  expect(document.activeElement).toBe(screen.getByLabelText('编辑对话名'))
  screen.getByLabelText('搜索对话').focus()
  rerender(view('f'))
  expect(document.activeElement).toBe(screen.getByLabelText('搜索对话'))
})

test('草稿只使用当前文字的计算结果，切换后迟到的回读不能覆盖新话题', async () => {
  const counts = new Map<string, (count: number) => void>()
  mockIPC((command, args) => {
    if (command !== 'token_count') throw new Error(command)
    const { text } = args as { text: string }
    return new Promise<number>((resolve) => counts.set(text, resolve))
  })
  const view = { ...props, onSend: async () => {} }
  const { rerender } = render(<Composer {...view} />)
  const first = '请用 Python 验证这组排列。'
  const second = first + '\n请逐步解释。'
  fireEvent.change(screen.getByLabelText('消息'), { target: { value: first } })
  await waitFor(() => expect(counts.has(first)).toBe(true))
  rerender(<Composer {...view} topicId="b" />)
  fireEvent.change(screen.getByLabelText('消息'), { target: { value: second } })
  await waitFor(() => expect(counts.has(second)).toBe(true))
  await act(async () => {
    counts.get(second)!(15)
    counts.get(first)!(10)
  })
  expect(screen.getByText('15 Tokens')).toBeTruthy()
  fireEvent.change(screen.getByLabelText('消息'), { target: { value: '' } })
  expect(screen.queryByText(/Tokens/)).toBeNull()
})

test('Flash 1214 默认档显示 high 位置，实际发送沿用服务端默认', async () => {
  const user = userEvent.setup()
  const received: ModelConfig[] = []
  render(
    <Composer
      {...props}
      onSend={async (_, __, models) => {
        received.push(...models)
      }}
    />
  )
  await user.click(screen.getByRole('button', { name: '响应设置' }))
  const slider = screen.getByRole<HTMLInputElement>('slider', { name: 'Flash 推理档位' })
  expect(slider.value).toBe('2')
  await user.click(screen.getByRole('button', { name: '关闭响应设置' }))
  await user.type(screen.getByLabelText('消息'), '核对{Enter}')
  expect(received[0].effort).toBeNull()
})

test('WebKit 选词前后无 composing 标志的回车不会误发，发送时保留最终汉字', async () => {
  const received: string[] = []
  const user = userEvent.setup()
  render(
    <Composer
      {...props}
      onSend={async (text) => {
        received.push(text)
      }}
    />
  )
  const input = screen.getByRole('textbox')
  fireEvent.compositionStart(input)
  fireEvent.change(input, { target: { value: 'shuxue' } })
  fireEvent.keyDown(input, { key: 'Enter' })
  fireEvent.compositionEnd(input, { target: { value: '数学' } })
  fireEvent.keyDown(input, { key: 'Enter' })
  expect(received).toEqual([])
  await user.click(input)
  await user.keyboard('{Enter}')
  expect(received).toEqual(['数学'])
})

test('快捷键回到草稿并选择模型，确认中文候选未切换，下一次回车生效', async () => {
  const user = userEvent.setup()
  const ref: { current: ComposerHandle | null } = { current: null }
  render(
    <>
      <input aria-label="查询" />
      <Composer {...props} ref={ref} models={[flash, { ...astra, name: '数学模型' }]} onSend={async () => {}} />
    </>
  )
  const input = screen.getByLabelText('消息')
  await user.type(input, '草稿')
  await user.click(screen.getByLabelText('查询'))
  await user.keyboard('{Meta>}i{/Meta}')
  expect(document.activeElement).toBe(input)
  fireEvent.keyDown(input, { key: 'M', metaKey: true, shiftKey: true, isComposing: true })
  expect(screen.queryByRole('dialog')).toBeNull()
  await user.keyboard('{Meta>}{Shift>}M{/Shift}{/Meta}')
  const search = screen.getByRole('searchbox')
  fireEvent.keyDown(search, { key: 'i', metaKey: true })
  expect(document.activeElement).toBe(search)
  fireEvent.compositionStart(search)
  fireEvent.change(search, { target: { value: '数学' } })
  fireEvent.compositionEnd(search)
  fireEvent.keyDown(search, { key: 'Enter' })
  expect(ref.current?.getSelection().selected[0].id).toBe('flash')
  await user.keyboard('{Enter}')
  expect(ref.current?.getSelection().selected[0].id).toBe('astra')
  expect(document.activeElement).toBe(input)
  expect((input as HTMLTextAreaElement).value).toBe('草稿')
})

test('切换话题后仍能补选并排回答，调整普通推理档位不应关闭已开启的协同', async () => {
  const user = userEvent.setup()
  const ref: { current: ComposerHandle | null } = { current: null }
  const view = { ...props, ref, onSend: async () => {} }
  const { rerender } = render(<Composer {...view} />)
  const click = (name: string) => user.click(screen.getByRole('button', { name }))
  await click('选择模型')
  await click('多选')
  await user.keyboard('{Escape}')
  rerender(<Composer {...view} topicId="b" />)
  rerender(<Composer {...view} />)
  await click('选择模型')
  await user.click(screen.getByRole('option', { name: 'Astra' }))
  expect(ref.current?.getSelection().selected).toEqual([flash, astra])
  await click('多选')
  await click('关闭模型选择')
  await click('响应设置')
  await click('多路径协同')
  await click('max')
  expect(ref.current?.getSelection()).toEqual({ selected: [{ ...flash, effort: 'max' }], pro: true, warning: '' })
})

test('中文候选未确认时鼠标发送也不会提交拼音', async () => {
  const user = userEvent.setup()
  const received: string[] = []
  render(
    <Composer
      {...props}
      onSend={async (text) => {
        received.push(text)
      }}
    />
  )
  const input = screen.getByLabelText('消息')
  fireEvent.compositionStart(input)
  fireEvent.change(input, { target: { value: 'shuxue' } })
  await user.click(screen.getByRole('button', { name: '发送' }))
  expect(received).toEqual([])
  fireEvent.compositionEnd(input, { target: { value: '数学' } })
  await user.click(screen.getByRole('button', { name: '发送' }))
  expect(received).toEqual(['数学'])
})

test('切换话题关闭未提交的选择，编辑与发送使用本话题的模型和档位', async () => {
  const ref: { current: ComposerHandle | null } = { current: null }
  const user = userEvent.setup()
  const view = { ...props, ref, onSend: async () => {} }
  const { rerender } = render(<Composer {...view} />)
  await user.click(screen.getByRole('button', { name: '选择模型' }))
  await user.click(screen.getByRole('option', { name: 'Astra' }))
  await user.click(screen.getByRole('button', { name: '响应设置' }))
  await user.click(screen.getByRole('button', { name: 'max' }))
  await user.click(screen.getByRole('button', { name: '多路径协同' }))
  fireEvent(screen.getByRole('dialog'), new Event('cancel'))
  await user.click(screen.getByRole('button', { name: '选择模型' }))
  await user.type(screen.getByRole('searchbox'), 'Flash')
  rerender(<Composer {...view} topicId="b" />)
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(ref.current?.getSelection()).toEqual({ selected: [flash], pro: false, warning: '' })
  rerender(<Composer {...view} />)
  expect(ref.current?.getSelection()).toEqual({ selected: [{ ...astra, effort: 'max' }], pro: true, warning: '' })
})

test('设置更改后阻止提交已失效的档位，保留草稿以重新选择', async () => {
  const user = userEvent.setup()
  const received: ModelConfig[] = []
  const send: ComposerProps['onSend'] = async (_, __, models) => {
    received.push(...models)
  }
  const view = { ...props, onSend: send }
  const { rerender } = render(<Composer {...view} />)
  await user.type(screen.getByRole('textbox'), '保留内容')
  await user.click(screen.getByRole('button', { name: '选择模型' }))
  await user.click(screen.getByRole('option', { name: 'Astra' }))
  await user.click(screen.getByRole('button', { name: '响应设置' }))
  await user.click(screen.getByRole('button', { name: 'Pro' }))
  fireEvent(screen.getByRole('dialog'), new Event('cancel'))
  const renamed = { ...flash, id: 'astra', protocol: 'deepSeek' as const }
  rerender(<Composer {...view} models={[renamed]} />)
  expect(screen.getByRole('alert').textContent).toMatch(/重新选择/)
  await user.type(screen.getByRole('textbox'), '{Enter}')
  expect(received).toEqual([])
  await user.click(screen.getByRole('button', { name: '选择模型' }))
  await user.click(screen.getByRole('option', { name: 'Flash' }))
  expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('保留内容')
  await user.click(screen.getByRole('button', { name: '发送' }))
  expect(received).toEqual([renamed])
})

test('同一批事件中连续添加附件，提交顺序和文件内容都不被覆盖', async () => {
  const received: Parameters<ComposerProps['onSend']>[] = []
  const user = userEvent.setup()
  render(
    <Composer
      {...props}
      onSend={async (...args) => {
        received.push(args)
      }}
    />
  )
  const input = screen.getByRole('textbox')
  act(() => {
    for (const name of ['甲', '乙']) {
      fireEvent.drop(input, { dataTransfer: { files: [new File([name], name + '.txt')], types: ['Files'] } })
    }
  })
  await waitFor(() => expect(screen.queryByText('读取中…')).toBeNull())
  await user.click(screen.getByRole('button', { name: '发送' }))
  expect(received[0][1].map((file) => file.data)).toEqual(['甲', '乙'])
})

test('富文本附带的预览图不会覆盖粘贴的文字，文件选择后可接着输入', async () => {
  const user = userEvent.setup()
  const received: Parameters<ComposerProps['onSend']>[] = []
  render(
    <Composer
      {...props}
      onSend={async (...args) => {
        received.push(args)
      }}
    />
  )
  const field = screen.getByLabelText('消息')
  const clipboardData = {
    files: [new File(['preview'], 'image.png', { type: 'image/png' })],
    getData: (type: string) => (type === 'text/plain' ? '矩形' : type === 'text/html' ? '<b>矩形</b>' : '')
  }
  expect(fireEvent.paste(field, { clipboardData })).toBe(true)
  expect(screen.queryByLabelText('移除 image.png')).toBeNull()
  const add = screen.getByRole('button', { name: /^添加图片/ })
  add.focus()
  fireEvent.change(screen.getByLabelText('选择附件'), { target: { files: [new File(['甲行\n乙行\n'], '01.txt')] } })
  await waitFor(() => expect(screen.queryByText('读取中…')).toBeNull())
  expect(document.activeElement).toBe(field)
  await user.keyboard('核对{Enter}')
  expect(received[0].slice(0, 2)).toEqual(['核对', [{ name: '01.txt', mime: 'text/plain', data: '甲行\n乙行\n' }]])
})

test('中文选词不触发发送，提交失败保留原话题的草稿和附件顺序', async () => {
  const user = userEvent.setup()
  const received: Parameters<ComposerProps['onSend']>[] = []
  const send: ComposerProps['onSend'] = async (...args) => {
    received.push(args)
    throw new Error('保存失败')
  }
  const { rerender } = render(<Composer {...props} onSend={send} />)
  const input = screen.getByRole('textbox', { name: '消息' }) as HTMLTextAreaElement
  await user.type(input, '证明')
  fireEvent.keyDown(input, { key: 'Enter', isComposing: true })
  fireEvent.keyDown(input, { key: 'Enter', keyCode: 229 })
  await user.keyboard('{Shift>}{Enter}{/Shift}请看附件')
  expect(received).toHaveLength(0)
  const files = [new File(['一'], 'a.txt'), new File(['二'], 'b.txt')]
  fireEvent.drop(input, { dataTransfer: { files, types: ['Files'] } })
  await waitFor(() => expect(screen.queryByText('读取中…')).toBeNull())
  await user.keyboard('{Enter}')
  expect((await screen.findByRole('alert')).textContent).toContain('保存失败')
  expect(received[0][1].map((f) => f.data)).toEqual(['一', '二'])
  rerender(<Composer {...props} topicId="b" onSend={send} />)
  expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('')
  expect(screen.queryByText('a.txt')).toBeNull()
  rerender(<Composer {...props} onSend={send} />)
  expect((screen.getByRole('textbox') as HTMLTextAreaElement).value).toBe('证明\n请看附件')
  expect(screen.getByText('b.txt')).toBeTruthy()
})

test('原生 Pro 与协同不可叠加，并排提交保留每个模型的选择和档位', async () => {
  const user = userEvent.setup()
  const received: Parameters<ComposerProps['onSend']>[] = []
  render(
    <Composer
      {...props}
      onSend={async (...args) => {
        received.push(args)
      }}
    />
  )
  await user.click(screen.getByRole('button', { name: '选择模型' }))
  await user.click(screen.getByRole('option', { name: 'Astra' }))
  await user.click(screen.getByRole('button', { name: '响应设置' }))
  expect((screen.getByRole('button', { name: '多路径协同' }) as HTMLButtonElement).disabled).toBe(true)
  fireEvent(screen.getByRole('dialog'), new Event('cancel'))
  await user.click(screen.getByRole('button', { name: '选择模型' }))
  await user.click(screen.getByRole('button', { name: '多选' }))
  await user.click(screen.getByRole('option', { name: 'Flash' }))
  fireEvent(screen.getByRole('dialog'), new Event('cancel'))
  await user.click(screen.getByRole('button', { name: '响应设置' }))
  const slider = screen.getByLabelText('Flash 推理档位')
  fireEvent.change(slider, { target: { value: '1' } })
  fireEvent.change(slider, { target: { value: '2' } })
  fireEvent(screen.getByRole('dialog'), new Event('cancel'))
  await user.type(screen.getByRole('textbox'), '题目{Enter}')
  expect(received).toEqual([['题目', [], [astra, { ...flash, effort: 'high' }], false]])
})
