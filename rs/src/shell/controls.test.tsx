// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { afterEach, expect, test } from 'vitest'

import { SegmentedControl, Switch } from './controls'

afterEach(cleanup)

test('方向键只更改当前分段选择，空格切换开关且不提交表单', async () => {
  const user = userEvent.setup()
  const options = [
    { value: 'stdio', label: '标准输入输出' },
    { value: 'http', label: '流式 HTTP' }
  ]
  function Form() {
    const [transport, setTransport] = useState('stdio')
    const [enabled, setEnabled] = useState(false)
    const [submitted, setSubmitted] = useState(false)
    return (
      <form
        onSubmit={(event) => {
          event.preventDefault()
          setSubmitted(true)
        }}>
        <SegmentedControl label="传输方式" options={options} value={transport} onChange={setTransport} />
        <Switch label="向模型提供工具" checked={enabled} onChange={setEnabled} />
        <output>{submitted ? '已保存' : transport}</output>
      </form>
    )
  }
  render(<Form />)
  await user.tab()
  await user.keyboard('{ArrowRight}')
  const http = screen.getByRole('radio', { name: '流式 HTTP', checked: true })
  expect(document.activeElement).toBe(http)
  await user.tab()
  await user.keyboard(' ')
  expect(document.activeElement).toBe(screen.getByRole('switch', { checked: true }))
  expect(screen.getByRole('status').textContent).toBe('http')
})
