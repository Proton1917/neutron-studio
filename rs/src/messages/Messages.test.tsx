// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, expect, it } from 'vitest'

import type { Message } from '../types'
import { Markdown } from './Markdown'
import { Messages, type MessagesProps } from './Messages'

afterEach(cleanup)
afterEach(clearMocks)

// jsdom lacks native modal display.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true
}
HTMLDialogElement.prototype.close = function () {
  this.open = false
}

function answer(id: string, options: Partial<Message> = {}): Message {
  return {
    id,
    role: 'assistant',
    topicId: 'test',
    parentId: null,
    groupId: null,
    revision: 1,
    sequence: 1,
    attemptId: '1',
    createdAt: 1,
    model: null,
    attachments: [],
    segments: [],
    status: 'complete',
    finishReason: null,
    error: null,
    usage: { input: 0, output: 0, reasoning: 0, cached: 0, cost: null },
    roundUsage: [],
    remainingRounds: 4,
    pro: null,
    ...options
  }
}

function props(messages: Message[]): MessagesProps {
  const unexpected = () => {
    throw new Error('unexpected message action')
  }
  return {
    messages,
    onEdit: unexpected,
    onBranch: unexpected,
    onDelete: unexpected,
    onContinue: unexpected,
    onRegenerate: unexpected,
    onApprove: unexpected,
    onStop: unexpected
  }
}

it('navigates between empty branches and only deletes the confirmed empty slot', async () => {
  const user = userEvent.setup()
  const response = answer('a')
  const messages = [
    response,
    ...['first', 'second'].map((id) =>
      answer(id, {
        parentId: 'a',
        role: 'user',
        awaitingInput: true
      })
    )
  ]
  const events: string[] = []
  const handlers = {
    ...props(messages),
    onBranch: (id: string) => events.push(id),
    onReserve: (id: string) => events.push('new ' + id),
    onFocusComposer: () => events.push('focus'),
    onDelete: (id: string, empty?: boolean) => events.push('delete ' + id + ' ' + empty)
  }
  const view = render(<Messages {...handlers} leafId="second" />)
  expect(screen.getAllByRole('button', { name: '编辑消息' })).toHaveLength(1)
  await user.click(screen.getByRole('button', { name: '新建分支' }))
  await user.click(screen.getByRole('button', { name: '上一分支' }))
  view.rerender(<Messages {...handlers} leafId="first" />)
  await user.click(screen.getByRole('button', { name: '在此分支输入' }))
  await user.click(screen.getByRole('button', { name: '删除待输入分支' }))
  await user.click(screen.getByRole('button', { name: '删除分支' }))
  expect(events).toEqual(['new a', 'first', 'focus', 'delete first true'])
})

it('reassembles split LaTeX and code, preserving raw Markdown and whitespace when copying', async () => {
  const user = userEvent.setup()
  const prefix = '共有 $5!=120$ 种排列。\\(x^'
  const mid = '2\\)\n\n\\[\n\\frac{1}{2}\n\\]\n\n~~~py'
  const script = 'print("中文 $x$")  \n\n'
  const end = 'thon\n' + script + '\n~~~'
  const message = answer('1', { status: 'streaming', segments: [{ kind: 'text', text: prefix }] })
  const view = render(<Messages {...props([message])} />)
  expect(screen.getByText('5!=120')).toBeTruthy()
  expect(screen.queryByRole('button', { name: '运行 Python' })).toBeNull()
  const done = answer('1', { segments: [prefix, mid, end].map((text) => ({ kind: 'text', text })) })
  view.rerender(<Messages {...props([done])} />)
  expect(screen.getByText('x^2')).toBeTruthy()
  expect(screen.getByText('\\frac{1}{2}')).toBeTruthy()
  expect(screen.getByRole('button', { name: '运行 Python' })).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '折叠代码' }))
  expect(screen.queryByRole('code')).toBeNull()
  await user.click(screen.getByRole('button', { name: '复制代码' }))
  expect(await navigator.clipboard.readText()).toBe(script)
  await user.click(screen.getByRole('button', { name: '复制消息' }))
  expect(await navigator.clipboard.readText()).toBe(prefix + mid + end)
})

it('keeps historical code inert and network resources out of the document', () => {
  const source = [
    '~~~python',
    'print(1)',
    '~~~',
    '![image](https://example.invalid/test)',
    '[link](https://example.invalid)',
    '<img src="https://example.invalid">',
    '$\\includegraphics{https://example.invalid/plot}$'
  ].join('\n\n')
  render(<Markdown source={source} />)
  expect(screen.queryAllByRole('img')).toHaveLength(0)
  expect(screen.queryAllByRole('link')).toHaveLength(0)
  expect(screen.queryByRole('button', { name: '运行 Python' })).toBeNull()
})

it('routes actions to each parallel answer and selects a new branch for the same question', async () => {
  const user = userEvent.setup()
  const calls: string[] = []
  const usage = { input: 23, output: 11, reasoning: 3, cached: 2, cost: null }
  const messages = [
    answer('A', { groupId: 'pair', status: 'streaming' }),
    answer('B', { groupId: 'pair', status: 'length', usage, roundUsage: [usage] }),
    answer('C', { segments: [{ kind: 'text', text: '新回答' }] })
  ]
  const handlers = {
    ...props(messages),
    onBranch: (id: string) => calls.push('select ' + id),
    onContinue: (id: string) => calls.push('resume ' + id),
    onStop: (id: string) => calls.push('stop ' + id),
    onRegenerate: (id: string) => calls.push('regenerate ' + id)
  }
  const view = render(<Messages {...handlers} leafId="B" />)
  const [first, second] = screen.getAllByRole('article')
  const tokens = within(second).getByLabelText('Token 用量')
  expect(tokens.textContent).toBe('34 Tokens')
  await user.hover(tokens)
  expect(screen.getByText('缓存读取 2 Tokens')).toBeTruthy()
  await user.click(tokens)
  expect(screen.queryByText('缓存读取 2 Tokens')).toBeNull()
  expect(within(second).getByText(/第 1 轮.*输入 23.*输出 11.*思考 3/)).toBeTruthy()
  expect(within(first).queryByLabelText('Token 用量')).toBeNull()
  await user.click(within(first).getByRole('button', { name: '停止生成' }))
  await user.click(within(second).getByRole('button', { name: '继续生成' }))
  await user.click(within(second).getByRole('button', { name: '重新生成' }))
  await user.click(screen.getByRole('button', { name: '下一分支' }))
  expect(calls).toEqual(['stop A', 'resume B', 'regenerate B', 'select C'])
  view.rerender(<Messages {...handlers} leafId="C" />)
  expect(screen.getByText('新回答')).toBeTruthy()
  expect(screen.getAllByRole('article')).toHaveLength(1)
})

it('only allows approval when requested and exposes the saved result with its image', async () => {
  const user = userEvent.setup()
  const calls: unknown[] = []
  mockIPC((command) => {
    calls.push(command)
  })
  const pending = {
    kind: 'tool',
    status: 'pending',
    approved: null,
    progress: null,
    result: null,
    image: null,
    call: { id: 't1', name: 'python_execute', arguments: { code: 'print(7)', timeout: 120000 } }
  } as const
  const inactive = answer('M', { status: 'interrupted', segments: [pending] })
  const view = render(<Messages {...props([inactive])} />)
  expect(screen.queryByText('批准执行')).toBeNull()
  view.rerender(
    <Messages {...props([{ ...inactive, status: 'approval' }])} onApprove={(...args) => calls.push(args)} />
  )
  expect(screen.getByRole('button', { name: /python_execute.*等待批准/ })).toBeTruthy()
  expect(screen.getByText(/本机.*Pyodide.*沙盒/)).toBeTruthy()
  expect(screen.getByText(/120 秒（120000 毫秒）/)).toBeTruthy()
  expect(screen.queryByRole('button', { name: '运行 Python' })).toBeNull()
  await user.click(screen.getByRole('button', { name: '拒绝' }))
  expect(calls).toEqual([['M', 't1', false]])
  const image =
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLttAAAAABJRU5ErkJggg=='
  const approved = answer('N', { segments: [{ ...pending, approved: true, status: 'success', result: '7', image }] })
  const before = '~~~python\nprint(7)\n~~~'
  const after = '最少 $7$ 个矩形。'
  approved.segments.unshift({ kind: 'text', text: before })
  approved.segments.push({ kind: 'text', text: after })
  view.rerender(<Messages {...props([approved])} />)
  await user.click(screen.getByRole('button', { name: /执行完成/ }))
  await user.click(screen.getByRole('button', { name: '复制执行结果' }))
  expect(await navigator.clipboard.readText()).toBe('7')
  expect(screen.getByAltText('python_execute 输出图片').getAttribute('src')).toBe(image)
  // Joining text across a tool without a paragraph break corrupts the closing code fence.
  await user.click(screen.getByRole('button', { name: '复制消息' }))
  expect(await navigator.clipboard.readText()).toBe(before + '\n\n' + after)
})

it('uses only the saved exact alias for approval and keeps the original call intact', async () => {
  const user = userEvent.setup()
  const actions: unknown[] = []
  const alias = 'mcp__gcd_5fb01a767b04'
  const args = { a: 108, b: 72, delay: 5 }
  const request = (name: string, status: Message['status']) =>
    answer('m', {
      status,
      segments: [
        {
          kind: 'tool',
          status: 'pending',
          approved: null,
          progress: null,
          result: null,
          image: null,
          call: { id: 'call_26_1', name, arguments: args }
        }
      ]
    })
  mockIPC((command) => {
    actions.push(command)
    if (command === 'mcp_servers')
      return [
        { config: { name: '另一服务' }, tools: [{ name: 'gcd', alias: alias + 'x', description: '另一个工具' }] },
        { config: { name: '数学工具' }, tools: [{ name: 'gcd', alias, description: '计算两个整数的最大公约数。' }] }
      ]
  })
  const view = render(<Messages {...props([request(alias, 'interrupted')])} />)
  await user.click(screen.getByRole('button', { name: /gcd/ }))
  expect(actions).toEqual([])
  view.rerender(<Messages {...props([request(alias, 'approval')])} onApprove={(...args) => actions.push(args)} />)
  await screen.findByRole('button', { name: /数学工具.*gcd.*等待批准/ })
  expect(screen.getByText('计算两个整数的最大公约数。')).toBeTruthy()
  expect(screen.getByText(/调用 ID.*call_26_1/)).toBeTruthy()
  expect(screen.getByText(/mcp__gcd_5fb01a767b04/)).toBeTruthy()
  expect(JSON.parse(screen.getByRole('code').textContent!)).toEqual(args)
  await user.keyboard('{Enter}')
  expect(actions).toEqual(['mcp_servers'])
  await user.click(screen.getByRole('button', { name: '批准执行' }))
  expect(actions).toEqual(['mcp_servers', ['m', 'call_26_1', true]])
  view.rerender(<Messages {...props([request('mcp__gcd_missing', 'approval')])} />)
  await screen.findByText(/无法确认工具来源/)
  expect(screen.getByRole('button', { name: /mcp__gcd_missing/ })).toBeTruthy()
  expect(screen.queryByText('计算两个整数的最大公约数。')).toBeNull()
})

it('renders standalone equations as display math after reopening, including one-line fences', () => {
  const source = ['$$a^2+b^2=c^2$$', '\\[x=2\\]', '$$\n\\sum_i x_i\n$$', '\\begin{align}y&=x^2\\end{align}'].join(
    '\n\n'
  )
  render(<Markdown source={source} />)
  // MathML distinguishes display from inline presentation for assistive technology.
  const formulas = screen.getAllByRole('math', { hidden: true })
  expect(formulas).toHaveLength(4)
  expect(formulas.every((math) => math.getAttribute('display') === 'block')).toBe(true)
})

it('reports interrupted collaborative work without losing a completed route', async () => {
  const user = userEvent.setup()
  const usage = answer('1').usage
  const interrupted = answer('pro', {
    status: 'interrupted',
    pro: {
      routes: [
        { id: 'A', status: 'running', step: 2, usage },
        { id: 'B', status: 'done', step: 1, usage, answer: '最少 7 个矩形。' }
      ]
    }
  })
  render(<Messages {...props([interrupted])} />)
  await user.click(screen.getByRole('button', { name: /协同推理/ }))
  expect(screen.getByText(/A .*已中断/)).toBeTruthy()
  await user.click(screen.getByText(/B .*完成/))
  expect(screen.getByText('最少 7 个矩形。')).toBeTruthy()
})

it('previews a stopped equation without adding a closing fence to the copied or resumed source', async () => {
  const user = userEvent.setup()
  const prefix = '共有 $5! = 120$ 种排列。\n\n$$\\min_{\\pi \\in S_5} R('
  const suffix = '\\pi) = 7$$\n\n从 1 编号，一组最优排列为 $(1, 3, 5, 2, 4)$。'
  const page = (status: Message['status'], texts: string[]) => (
    <Messages
      {...props([
        answer('1', {
          status,
          segments: texts.map((text) => ({ kind: 'text', text }))
        })
      ])}
    />
  )
  const annotations = () =>
    screen.getAllByRole('math', { hidden: true }).map((math) => math.querySelector('annotation')?.textContent)
  const view = render(page('streaming', [prefix]))
  expect(annotations()).toEqual(['5! = 120', '\\min_{\\pi \\in S_5} R('])
  view.rerender(page('stopped', [prefix]))
  expect(annotations()).toEqual(['5! = 120', '\\min_{\\pi \\in S_5} R('])
  await user.click(screen.getByRole('button', { name: '复制消息' }))
  expect(await navigator.clipboard.readText()).toBe(prefix)
  await user.click(screen.getByRole('button', { name: '编辑消息' }))
  expect((screen.getByRole('textbox', { name: '消息正文' }) as HTMLTextAreaElement).value).toBe(prefix)
  await user.click(screen.getByRole('button', { name: '取消' }))
  view.rerender(page('complete', [prefix, suffix]))
  expect(annotations()).toEqual(['5! = 120', '\\min_{\\pi \\in S_5} R(\\pi) = 7', '(1, 3, 5, 2, 4)'])
})

it('keeps incomplete commands and multiline derivations readable until the closing fence arrives', () => {
  const proof = '$$a+b\n=\\frac{1}{2}\n$$'
  const view = render(<Markdown source={'$$\\frac{1}{'} />)
  expect(screen.getByText('$$\\frac{1}{')).toBeTruthy()
  view.rerender(<Markdown source={'$$\r\n\\sum_{i=1}^n i'} />)
  expect(screen.getByRole('math', { hidden: true }).querySelector('annotation')?.textContent).toBe('\\sum_{i=1}^n i')
  for (let i = 1; i < proof.length; ++i) {
    view.rerender(<Markdown source={proof.slice(0, i)} />)
    expect(screen.queryByRole('math', { hidden: true })).toBeNull()
    expect(view.container.textContent?.replace(/\s/g, '')).toContain(proof.slice(0, i).replace(/\s/g, ''))
  }
  view.rerender(<Markdown source={proof} />)
  const math = screen.getByRole('math', { hidden: true })
  expect(math.getAttribute('display')).toBe('block')
  expect(math.querySelector('annotation')?.textContent?.trim()).toBe('a+b\n=\\frac{1}{2}')
  for (const open of ['$$', '$$\n']) {
    view.rerender(<Markdown source={open + 'a+b\n\n=\\frac{1}{2}\n$$'} />)
    expect(screen.getByRole('math', { hidden: true }).querySelector('annotation')?.textContent).toBe(
      'a+b\n\n=\\frac{1}{2}'
    )
  }
})

it('keeps escaped delimiters and currency literal without closing the actual formula', () => {
  const source = '价格 \\$3、$5 或 $6，\\\\(a\\\\) 与 \\\\[b\\\\]。代入 $x+\\$5$，再算 \\(y\\)。'
  const view = render(<Markdown source={source} />)
  expect(view.container.textContent).toContain('价格 $3、$5 或 $6，\\(a\\) 与 \\[b\\]。')
  const formulas = screen.getAllByRole('math', { hidden: true })
  expect(formulas.map((node) => node.querySelector('annotation')?.textContent)).toEqual(['x+\\$5', 'y'])
})

it('keeps subsequent Markdown and exact copy text available after invalid or unclosed math', async () => {
  const user = userEvent.setup()
  const script = '  a = "$x$"\t  \r\n\r\nprint(a)  \r\n'
  const source = '\\[\\badmacro{1}\\]\n\n$$\nx=1\n\n## 核对\n\n~~~python\r\n' + script + '\r\n~~~'
  render(<Messages {...props([answer('1', { segments: [{ kind: 'text', text: source }] })])} />)
  expect(screen.getByText('\\[\\badmacro{1}\\]')).toBeTruthy()
  expect(screen.getByRole('heading', { name: '核对' })).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '复制代码' }))
  expect(await navigator.clipboard.readText()).toBe(script)
  await user.click(screen.getByRole('button', { name: '复制消息' }))
  expect(await navigator.clipboard.readText()).toBe(source)
})

it('selects or stops an active alternative without stopping the visible answer', async () => {
  const user = userEvent.setup()
  const messages = [answer('other', { status: 'streaming' }), answer('selected', { status: 'complete' })]
  const requests: string[] = []
  const handlers = {
    ...props(messages),
    onBranch: (id: string) => requests.push('select ' + id),
    onStop: (id: string) => requests.push('stop ' + id)
  }
  const view = render(<Messages {...handlers} leafId="selected" />)
  await user.click(screen.getByRole('button', { name: /停止其他分支/ }))
  await user.click(screen.getByRole('button', { name: /查看其他分支/ }))
  expect(requests).toEqual(['stop other', 'select other'])
  view.rerender(<Messages {...handlers} leafId="other" />)
  expect(screen.queryByRole('button', { name: /停止其他分支/ })).toBeNull()
  expect(screen.getByRole('button', { name: '停止生成' })).toBeTruthy()
})

it('retains the edited question on rejection and retries with the same source Markdown', async () => {
  const user = userEvent.setup()
  const message = answer('q', { role: 'user', segments: [{ kind: 'text', text: '原问题 $x$' }] })
  const edits: string[] = []
  render(
    <Messages
      {...props([message])}
      onEdit={async (_id, text, role) => {
        edits.push(role + ' ' + text)
        if (edits.length === 1) throw new Error('请检查模型')
      }}
    />
  )
  await user.click(screen.getByRole('button', { name: '编辑消息' }))
  const editor = screen.getByRole('textbox', { name: '消息正文' }) as HTMLTextAreaElement
  await user.type(editor, ' 与 $y$')
  await user.click(screen.getByRole('button', { name: '发送到新分支' }))
  expect((await screen.findByRole('alert')).textContent).toContain('请检查模型')
  expect(editor.value).toBe('原问题 $x$ 与 $y$')
  await user.click(screen.getByRole('button', { name: '发送到新分支' }))
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(edits).toEqual(['user 原问题 $x$ 与 $y$', 'user 原问题 $x$ 与 $y$'])
})

it('preserves blank lines across a long streamed proof, a fenced literal, and a later footnote', async () => {
  const user = userEvent.setup()
  const prefix = '第一步，固定任一空格排列。\n\n'.repeat(72)
  const proof = '\\[\nA\n=\n\n\\frac{1}{2}\n\\]'
  const code = '# 公式\nprint("\\\\[")\n\nprint("$$")'
  const source = prefix + proof + '\n\n~~~python\n' + code + '\n~~~'
  const view = render(<Markdown source={prefix + proof.slice(0, -2)} />)
  view.rerender(<Markdown source={source} />)
  expect(screen.getByRole('math', { hidden: true }).getAttribute('display')).toBe('block')
  await user.click(screen.getByRole('button', { name: '复制代码' }))
  expect(await navigator.clipboard.readText()).toBe(code)
  view.rerender(<Markdown source={'修订[^n]\n\n' + source + '\n\n[^n]: 原式为 $x$。'} />)
  expect(screen.getAllByRole('math', { hidden: true })).toHaveLength(2)
  expect(view.container.textContent).toContain('原式为')
})

it('does not absorb code or the next proof after a broken display fence', async () => {
  const user = userEvent.setup()
  const source = '$$x=1\n\n~~~text\n$$\n~~~\n\n## 结论\n\n$$\ny=7\n$$'
  const view = render(<Markdown source={source} />)
  expect(screen.getByRole('heading', { name: '结论' })).toBeTruthy()
  expect(screen.getByRole('math', { hidden: true }).querySelector('annotation')?.textContent).toBe('y=7')
  await user.click(screen.getByRole('button', { name: '复制代码' }))
  expect(await navigator.clipboard.readText()).toBe('$$')
  for (const open of ['$$', '$$\n']) {
    view.rerender(<Markdown source={open + '\\min_{x} R(\n\n下一段继续证明。\n\n$$\ny=7\n$$'} />)
    expect(screen.getByText('下一段继续证明。')).toBeTruthy()
    expect(screen.getByRole('math', { hidden: true }).querySelector('annotation')?.textContent).toBe('y=7')
  }
})

it('keeps trailing line breaks from an interrupted code block until the closing fence arrives', async () => {
  const user = userEvent.setup()
  const script = 'print("结果")  \r\n\r\n'
  const source = '~~~python\r\n' + script
  render(<Markdown source={source} />)
  await user.click(screen.getByRole('button', { name: '复制代码' }))
  expect(await navigator.clipboard.readText()).toBe(script)
})
