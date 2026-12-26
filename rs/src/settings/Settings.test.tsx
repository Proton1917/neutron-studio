// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { afterEach, beforeAll, expect, test } from 'vitest'

import type { ModelConfig } from '../types'
import { Settings, type AppSettings } from './Settings'

const flash: ModelConfig = {
  id: 'flash',
  name: 'Flash',
  model: 'deepseek/deepseek-v4.1-flash-1214',
  protocol: 'openRouter',
  endpoint: 'https://router.invalid/api/v1',
  maxTokens: 200000,
  temperature: null,
  contextWindow: null,
  provider: null,
  effort: null,
  tools: true,
  vision: true,
  pdf: false,
  retries: 0,
  maxToolRounds: 100
}
const astra: ModelConfig = {
  ...flash,
  id: 'astra',
  name: 'Astra',
  model: 'gpt-6.3-astra',
  protocol: 'responses',
  endpoint: 'https://other.invalid/v1'
}

function Editor({ save }: { save: (next: AppSettings) => void }) {
  const [s, set] = useState<AppSettings>({ defaultModel: 'flash', models: [flash, astra], proxy: null })
  return (
    <Settings
      onClose={() => {}}
      settings={s}
      onSaved={(next) => {
        save(next)
        set(next)
      }}
    />
  )
}

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true
  }
  HTMLDialogElement.prototype.close = function () {
    this.open = false
  }
})

function press(user: ReturnType<typeof userEvent.setup>, name: string | RegExp) {
  return user.click(screen.getByRole('button', { name }))
}

afterEach(() => {
  cleanup()
  clearMocks()
})

test('换模型或接口后不保留上次未提交的密钥，设置和密钥分别提交', async () => {
  const user = userEvent.setup()
  const requests: unknown[] = []
  mockIPC((cmd, args) => {
    if (cmd === 'has_api_key') return false
    requests.push({ cmd, args })
    if (cmd === 'save_settings') return (args as { settings: AppSettings }).settings
  })
  render(<Editor save={() => {}} />)
  await user.type(screen.getByLabelText('API 密钥'), 'not-saved')
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  expect(requests).toHaveLength(0)
  await press(user, /^OpenAI · other/)
  expect(screen.getByLabelText<HTMLInputElement>('API 密钥').value).toBe('')
  await user.type(screen.getByLabelText('API 密钥'), 'discard-me')
  const endpoint = screen.getByLabelText('接口地址')
  await user.clear(endpoint)
  await user.type(endpoint, 'https://new.invalid/v1')
  expect(screen.queryByLabelText('API 密钥')).toBeNull()
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  expect((await screen.findByLabelText<HTMLInputElement>('API 密钥')).value).toBe('')
  expect(JSON.stringify(requests)).not.toMatch(/not-saved|discard-me/)
  await user.type(screen.getByLabelText('API 密钥'), 'temporary-sample')
  await user.click(screen.getByRole('button', { name: '保存密钥' }))
  await screen.findByText('密钥已存入 RS 钥匙串。')
  expect(screen.getByLabelText<HTMLInputElement>('API 密钥').value).toBe('')
  expect(requests.at(-1)).toMatchObject({
    cmd: 'set_api_key',
    args: { model: { id: 'astra', endpoint: 'https://new.invalid/v1' } }
  })
})

test('取消手动限额并指定上游，另一模型单独切换 Pro 和默认模型', async () => {
  const user = userEvent.setup()
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  let saved: AppSettings | undefined
  render(
    <Editor
      save={(next) => {
        saved = next
      }}
    />
  )
  await press(user, '编辑模型 Flash')
  await user.clear(screen.getByLabelText(/输出上限/))
  await user.type(screen.getByLabelText(/指定上游/), 'DeepSeek')
  await press(user, '完成')
  await press(user, /^OpenAI · other/)
  await press(user, '编辑模型 Astra')
  await user.selectOptions(screen.getByLabelText('推理档位'), 'pro')
  await press(user, '完成')
  await press(user, '默认模型')
  await user.selectOptions(screen.getByLabelText('默认模型'), 'astra')
  await press(user, '通用')
  await user.selectOptions(screen.getByLabelText('网络代理'), 'direct')
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  await screen.findByText('设置已保存')
  expect(saved).toMatchObject({
    defaultModel: 'astra',
    proxy: '',
    models: [
      { maxTokens: null, provider: { only: ['DeepSeek'], order: ['DeepSeek'], allow_fallbacks: false } },
      { maxTokens: 200000, effort: 'pro', provider: null }
    ]
  })
})

test('更换默认模型同时切换密钥目标，更新失败可原地重试，输入不进入设置或错误信息', async () => {
  const user = userEvent.setup()
  const calls: unknown[] = []
  mockIPC((cmd, args) => {
    if (cmd === 'has_api_key') return false
    calls.push({ cmd, args })
    if (calls.length === 1) throw 'sample-failure'
  })
  render(<Editor save={() => {}} />)
  await press(user, '默认模型')
  await user.selectOptions(screen.getByLabelText('默认模型'), 'astra')
  await press(user, '模型服务')
  expect(screen.getByLabelText<HTMLInputElement>('接口地址').value).toBe(astra.endpoint)
  const field = screen.getByLabelText<HTMLInputElement>('API 密钥')
  await user.type(field, 'sample-failure{Enter}')
  expect((await screen.findByRole('alert')).textContent).not.toContain('sample-failure')
  expect(field.value).toBe('sample-failure')
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  expect(calls).toHaveLength(1)
  await user.click(screen.getByRole('button', { name: '保存密钥' }))
  await screen.findByText('密钥已存入 RS 钥匙串。')
  expect(field.value).toBe('')
  expect(calls[1]).toMatchObject({ cmd: 'set_api_key', args: { model: astra, key: 'sample-failure' } })
})

test('非法数字不能被当作自动限额，修正后保留模型、代理和其他上游约束', async () => {
  const user = userEvent.setup()
  let saved: AppSettings | undefined
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  const proxy = 'socks5h://localhost:1080'
  const constrained = { ...flash, provider: { zdr: true, max_price: { completion: 1 } } }
  render(
    <Settings
      onClose={() => {}}
      settings={{ defaultModel: 'flash', models: [constrained, astra], proxy }}
      onSaved={(value) => {
        saved = value
      }}
    />
  )
  await press(user, '通用')
  await user.selectOptions(screen.getByLabelText('网络代理'), 'direct')
  await user.selectOptions(screen.getByLabelText('网络代理'), 'manual')
  expect(screen.getByLabelText<HTMLInputElement>(/代理地址/).value).toBe(proxy)
  await press(user, '模型服务')
  await press(user, '编辑模型 Flash')
  await user.type(screen.getByLabelText(/指定上游/), ' DeepSeek ')
  const limit = screen.getByLabelText(/输出上限/)
  await user.clear(limit)
  await user.type(limit, '1.2')
  await press(user, '完成')
  expect((await screen.findByRole('alert')).textContent).toContain('整数')
  expect(saved).toBeUndefined()
  expect(screen.getByLabelText<HTMLInputElement>('显示名称').value).toBe('Flash')
  await user.clear(screen.getByLabelText(/输出上限/))
  await press(user, '完成')
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  await screen.findByText('设置已保存')
  expect(saved).toMatchObject({
    proxy,
    defaultModel: 'flash',
    models: [
      {
        maxTokens: null,
        provider: { ...constrained.provider, only: ['DeepSeek'], order: ['DeepSeek'], allow_fallbacks: false }
      },
      astra
    ]
  })
})

test('原生 DeepSeek 在思考时禁用温度，V4 Pro 不接收图片，切回 Flash 后恢复图片能力', async () => {
  const user = userEvent.setup()
  mockIPC(() => false)
  const model: ModelConfig = { ...flash, protocol: 'deepSeek', model: 'deepseek-flash' }
  render(
    <Settings
      onClose={() => {}}
      settings={{ defaultModel: model.id, models: [model], proxy: null }}
      onSaved={() => {}}
    />
  )
  await press(user, '编辑模型 Flash')
  await user.click(screen.getByText('高级参数与模型能力'))
  const temperature = screen.getByLabelText<HTMLInputElement>('温度')
  expect(temperature.disabled).toBe(true)
  await user.selectOptions(screen.getByLabelText('推理档位'), 'none')
  expect(temperature.disabled).toBe(false)
  const vision = screen.getByRole<HTMLButtonElement>('switch', { name: '图片' })
  const modelId = screen.getByLabelText('模型 ID')
  await user.clear(modelId)
  await user.type(modelId, ' deepseek-v4-pro ')
  expect(vision.disabled).toBe(true)
  expect(vision.getAttribute('aria-checked')).toBe('false')
  await user.clear(modelId)
  await user.type(modelId, 'deepseek-flash')
  expect(vision.disabled).toBe(false)
  expect(vision.getAttribute('aria-checked')).toBe('true')
})

test('重新查询钥匙串失败时不使用旧状态，恢复后再允许更新', async () => {
  const user = userEvent.setup()
  let available = true
  mockIPC((cmd, args) => {
    if (cmd === 'has_api_key') {
      if (!available) throw 'synthetic rejection'
      return true
    }
    if (cmd === 'save_settings') return (args as { settings: AppSettings }).settings
  })
  render(<Editor save={() => {}} />)
  await screen.findByRole('button', { name: '删除密钥' })
  available = false
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  await screen.findByText(/无法查询 RS 钥匙串/)
  expect(screen.queryByRole('button', { name: '删除密钥' })).toBeNull()
  expect(screen.getByRole<HTMLButtonElement>('button', { name: '保存密钥' }).disabled).toBe(true)
  available = true
  await user.click(screen.getByRole('button', { name: '重新查询' }))
  await screen.findByRole('button', { name: '删除密钥' })
})

test('其他模型的地址中含账号或查询参数时定位该配置，修正地址后才能提交', async () => {
  const user = userEvent.setup()
  const submitted: unknown[] = []
  mockIPC((cmd, args) => {
    if (cmd === 'has_api_key') return false
    submitted.push(args)
    return (args as { settings: AppSettings }).settings
  })
  render(<Editor save={() => {}} />)
  const endpoint = screen.getByLabelText('接口地址')
  await user.clear(endpoint)
  await user.type(endpoint, 'https://example.invalid/v1?token=test-only')
  await press(user, /^OpenAI · other/)
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  expect(submitted).toHaveLength(0)
  expect(screen.getByLabelText<HTMLInputElement>('接口地址').value).toBe('https://example.invalid/v1?token=test-only')
  expect(screen.getByRole('alert').textContent).not.toContain('test-only')
  await user.clear(screen.getByLabelText('接口地址'))
  await user.type(screen.getByLabelText('接口地址'), 'https://new.invalid/v1')
  await user.click(screen.getByRole('button', { name: '保存设置' }))
  await screen.findByText('设置已保存')
  expect(submitted).toHaveLength(1)
  expect(JSON.stringify(submitted)).not.toContain('test-only')
})

test('服务商搜索保留当前配置，修改共用地址只影响相同协议和原地址的模型', async () => {
  const user = userEvent.setup()
  let result: AppSettings | undefined
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  const sibling = { ...flash, id: 'flash2', endpoint: flash.endpoint + '/', name: '第二个' }
  const other = { ...astra, endpoint: flash.endpoint }
  const models = [flash, sibling, other, { ...flash, id: 'flash3', endpoint: 'https://third.invalid/v1' }]
  render(
    <Settings
      settings={{ defaultModel: 'flash', models, proxy: null }}
      onClose={() => {}}
      onSaved={(v) => {
        result = v
      }}
    />
  )
  const search = screen.getByLabelText('搜索模型平台')
  await user.type(search, 'third')
  expect(screen.getByLabelText<HTMLInputElement>('接口地址').value).toBe(flash.endpoint)
  expect(screen.queryByRole('button', { name: /^OpenRouter · router/ })).toBeNull()
  await user.clear(search)
  const endpoint = screen.getByLabelText('接口地址')
  await user.clear(endpoint)
  await user.type(endpoint, 'https://fresh.invalid/v1')
  expect(screen.queryByLabelText('API 密钥')).toBeNull()
  await press(user, '保存设置')
  await screen.findByText('设置已保存')
  expect(result?.models.map((m) => m.endpoint)).toEqual([
    'https://fresh.invalid/v1',
    'https://fresh.invalid/v1',
    flash.endpoint,
    'https://third.invalid/v1'
  ])
})

test('关闭子弹窗不会关闭整个设置，新增配置可取消，未保存的更改需要确认', async () => {
  const user = userEvent.setup()
  let dismissed = 0
  const writes: unknown[] = []
  mockIPC((cmd, args) => {
    if (cmd !== 'has_api_key') writes.push(args)
    return false
  })
  render(
    <Settings
      settings={{ defaultModel: 'flash', models: [flash, astra], proxy: null }}
      onClose={() => {
        dismissed++
      }}
      onSaved={() => {}}
    />
  )
  await press(user, '添加模型')
  await user.type(screen.getByLabelText('模型 ID'), 'sample')
  fireEvent(screen.getByRole('dialog', { name: '添加模型' }), new Event('cancel', { cancelable: true }))
  expect(dismissed).toBe(0)
  expect(screen.queryByRole('button', { name: '编辑模型 sample' })).toBeNull()
  await press(user, '移除模型 Flash')
  await press(user, '取消')
  await press(user, '编辑模型 Flash')
  await user.clear(screen.getByLabelText(/输出上限/))
  await press(user, '完成')
  await press(user, '返回')
  await press(user, '继续编辑')
  expect(dismissed).toBe(0)
  await press(user, '返回')
  await press(user, '放弃更改')
  expect(dismissed).toBe(1)
  expect(writes).toEqual([])
})

test('保存时发现其他模型已有非法上限，自动定位并保留原值供修正', async () => {
  const user = userEvent.setup()
  let saved: AppSettings | undefined
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  const models = [{ ...flash, maxTokens: 1.2 }, astra]
  render(
    <Settings
      onClose={() => {}}
      settings={{ defaultModel: 'astra', models, proxy: null }}
      onSaved={(v) => {
        saved = v
      }}
    />
  )
  await press(user, '保存设置')
  expect((await screen.findByRole('alert')).textContent).toContain('整数')
  expect(screen.getByLabelText<HTMLInputElement>('显示名称').value).toBe('Flash')
  expect(screen.getByLabelText<HTMLInputElement>(/输出上限/).value).toBe('1.2')
  expect(saved).toBeUndefined()
  await user.clear(screen.getByLabelText(/输出上限/))
  await press(user, '完成')
  await press(user, '保存设置')
  await screen.findByText('设置已保存')
  expect(saved?.models[0].maxTokens).toBeNull()
})

test('相同主机的明文和加密地址可区分，含多个上游的配置不误显示为单个指定上游', async () => {
  const user = userEvent.setup()
  let saved: AppSettings | undefined
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  const provider = { only: ['First', 'Second'], order: ['Second', 'First'], allow_fallbacks: true, zdr: true }
  const models = [
    { ...flash, provider },
    { ...flash, id: 'http', endpoint: 'http://router.invalid/api/v1' }
  ]
  render(
    <Settings
      onClose={() => {}}
      settings={{ defaultModel: 'flash', models, proxy: null }}
      onSaved={(v) => {
        saved = v
      }}
    />
  )
  const services = screen.getAllByRole('button', { name: /^OpenRouter ·/ })
  expect(services[0].textContent).not.toEqual(services[1].textContent)
  await press(user, '编辑模型 Flash')
  expect(screen.getByLabelText<HTMLInputElement>(/指定上游/).value).toBe('')
  expect(screen.getByText(/First、Second/)).toBeTruthy()
  await user.selectOptions(screen.getByLabelText('推理档位'), 'low')
  await press(user, '完成')
  await press(user, '保存设置')
  await screen.findByText('设置已保存')
  expect(saved?.models[0].provider).toEqual(provider)
})

test('修改代理不重写已有带空格上游的顺序或回退策略', async () => {
  const user = userEvent.setup()
  let saved: AppSettings | undefined
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  const provider = { only: [' First '], order: ['Second', 'First'], allow_fallbacks: true, zdr: true }
  render(
    <Settings
      onClose={() => {}}
      settings={{ defaultModel: 'flash', models: [{ ...flash, provider }], proxy: null }}
      onSaved={(v) => {
        saved = v
      }}
    />
  )
  await press(user, '通用')
  await user.selectOptions(screen.getByLabelText('网络代理'), 'direct')
  await press(user, '保存设置')
  await screen.findByText('设置已保存')
  expect(saved?.models[0].provider).toEqual(provider)
})

test('共用地址编辑过程中清空或短暂匹配另一端点，改正后仅原组指向新端点', async () => {
  const user = userEvent.setup()
  let saved: AppSettings | undefined
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  const existing = 'https://new.invalid'
  const models = [flash, { ...flash, id: 'other', name: 'second' }, { ...flash, id: 'existing', endpoint: existing }]
  render(
    <Settings
      onClose={() => {}}
      settings={{ defaultModel: 'flash', models, proxy: null }}
      onSaved={(v) => {
        saved = v
      }}
    />
  )
  await user.clear(screen.getByLabelText('接口地址'))
  await press(user, '保存设置')
  expect(screen.getByRole('alert').textContent).toContain('接口地址')
  await user.type(screen.getByLabelText('接口地址'), existing)
  await user.tab()
  await user.type(screen.getByLabelText('接口地址'), '/v1')
  await press(user, '保存设置')
  expect(saved?.models.map((m) => m.endpoint)).toEqual([existing + '/v1', existing + '/v1', existing])
})

test('只查看模型参数再点完成，不应要求放弃并不存在的修改', async () => {
  const user = userEvent.setup()
  mockIPC(() => false)
  let closed = 0
  render(
    <Settings
      onClose={() => {
        closed++
      }}
      settings={{ defaultModel: 'flash', models: [flash], proxy: null }}
      onSaved={() => {}}
    />
  )
  await press(user, '编辑模型 Flash')
  await press(user, '完成')
  await press(user, '返回')
  expect(closed).toBe(1)
  expect(screen.queryByRole('button', { name: '放弃更改' })).toBeNull()
})

test('新增端点不改变原模型，重复地址不能冒充新端点，同名项按地址选择并可取消重置', async () => {
  const user = userEvent.setup()
  let saved: AppSettings | undefined
  mockIPC((cmd, args) => (cmd === 'save_settings' ? (args as { settings: AppSettings }).settings : false))
  render(
    <Editor
      save={(next) => {
        saved = next
      }}
    />
  )
  await press(user, '添加端点')
  await user.type(screen.getByLabelText('显示名称'), flash.name)
  const endpoint = screen.getByRole('textbox', { name: /^API 地址/ })
  await user.type(endpoint, flash.endpoint + '/')
  await press(user, '添加')
  expect(screen.getByRole('alert').textContent).toContain('已存在')
  await user.clear(endpoint)
  await user.type(endpoint, 'https://second.invalid/v1')
  await press(user, '添加')
  expect(screen.queryByLabelText('API 密钥')).toBeNull()
  await press(user, '默认模型')
  await user.selectOptions(screen.getByLabelText('默认模型'), screen.getByRole('option', { name: /second.invalid/ }))
  await press(user, '模型服务')
  await press(user, '重置 API 地址')
  await press(user, '取消')
  await press(user, '保存设置')
  await screen.findByText('设置已保存')
  expect(saved?.models).toMatchObject([flash, astra, { model: flash.model, endpoint: 'https://second.invalid/v1' }])
  expect(saved?.defaultModel).toBe(saved?.models[2].id)
  await press(user, '重置 API 地址')
  await press(user, '确认重置')
  await press(user, '保存设置')
  expect(saved?.models.map((m) => m.endpoint)).toEqual([flash.endpoint, astra.endpoint, 'https://openrouter.ai/api/v1'])
})
