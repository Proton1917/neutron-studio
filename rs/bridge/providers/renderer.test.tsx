// @vitest-environment jsdom
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, render, renderHook, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { SWRConfig } from 'swr'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import type { ApiKeyEntry } from '@shared/data/types/provider'

import type { ModelConfig } from '../../src/types'
import { copyForIpc } from '../preferences/cache'
import { createBridge } from '../runtime'
import { getDefaultModelId, getModel, getModelConfig, getProvider, install } from './index'

const endpoint = 'https://profile.invalid/custom'
const defaultModel: ModelConfig = {
  id: 'router-flash',
  name: 'Flash',
  protocol: 'openRouter',
  endpoint: 'https://router.invalid/api/v1',
  model: 'assistant/flash',
  provider: null,
  temperature: null,
  maxTokens: null,
  contextWindow: null,
  tools: false,
  vision: false,
  pdf: false,
  effort: null,
  maxToolRounds: 100,
  retries: 0
}
const alternate = {
  ...defaultModel,
  id: 'astra',
  name: 'Astra',
  protocol: 'responses' as const,
  model: 'gpt-6.3-astra',
  endpoint: 'https://openai.invalid/v1'
}
const records: Record<string, Record<string, unknown>> = {}
const sent: ModelConfig[][] = []
const now = Date.now()
const owners = [
  { id: 'first', name: '数学家', prompt: '', createdAt: now },
  { id: 'second', name: '助手乙', prompt: '', createdAt: now + 1 }
]
let keys: ApiKeyEntry[] = []
const keyWrites: ApiKeyEntry[][] = []
const checkedKeys: string[] = []
const storedHeaders: Record<string, string> = {}
let keyReads = 0

beforeEach(async () => {
  const settings = { models: [defaultModel, alternate], defaultModel: defaultModel.id, proxy: '' }
  for (const scope in records) delete records[scope]
  records.preferences = { 'app.language': 'zh-CN' }
  const topics = ['one', 'two'].map((id) => ({
    id,
    title: id,
    assistantId: 'first',
    activeLeafId: null,
    archived: false,
    updatedAt: now
  }))
  sent.length = 0
  keys = []
  keyWrites.length = 0
  checkedKeys.length = 0
  keyReads = 0
  for (const name in storedHeaders) delete storedHeaders[name]
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
  )
  mockIPC((name, args) => {
    const data = args as any
    switch (name) {
      case 'apply_window_appearance':
        return
      case 'get_settings':
        return copyForIpc(settings)
      case 'has_api_key':
        return false
      case 'save_settings':
        Object.assign(settings, copyForIpc(data.settings))
        return copyForIpc(settings)
      case 'read_records':
        return copyForIpc(data.key ? (records[data.scope]?.[data.key] ?? null) : (records[data.scope] ?? {}))
      case 'patch_records':
        Object.assign((records[data.scope] ??= {}), copyForIpc(data.updates))
        return
      case 'library_index':
        return copyForIpc({ assistants: owners, topics, topicId: 'one', records: records.library ?? {} })
      case 'library_change': {
        const patch = data.change.patch
        Object.assign((records.library ??= {}), copyForIpc(patch.updates))
        for (const edit of patch.edits ?? []) {
          if (edit.op === 'updateTopic')
            topics.find((t) => t.id === edit.id)!.assistantId = edit.assistantId ?? '__unlinked__'
          if (edit.op === 'createTopic')
            topics.push({
              id: edit.id,
              title: edit.name,
              assistantId: edit.assistantId ?? '__unlinked__',
              activeLeafId: null,
              archived: false,
              updatedAt: now
            })
        }
        return
      }
      case 'list_provider_models':
        return []
      case 'check_provider_model':
        checkedKeys.push(data.apiKeyOverride)
        data.reply.onmessage({ Ok: { latency: 10 } })
        return
      case 'reveal_provider_key':
        keyReads++
        return keyWrites.at(-1)?.find((entry) => entry.id === data.id)?.key
      case 'provider_headers':
        return Object.fromEntries(
          Object.entries(storedHeaders).map(([name, value]) => [name, data.reveal ? value : '••••••••'])
        )
      case 'update_provider_headers':
        for (const [name, value] of Object.entries(data.patch as Record<string, string | null>)) {
          if (value === null) delete storedHeaders[name]
          else storedHeaders[name] = value
        }
        return
      case 'provider_keys':
        return data.model.id === alternate.id ? [] : keys
      case 'update_provider_keys':
        keyWrites.push(copyForIpc(data.keys))
        keys = data.keys.map(({ id, label, isEnabled }: ApiKeyEntry) => ({
          id,
          label,
          isEnabled,
          keychainOnly: true,
          key: 'RS-KEYCHAIN-' + id
        }))
        return keys
      case 'chat_send':
        sent.push(data.input.models)
        throw '已在实际网络传输前停下'
      default:
        throw new Error('未配置测试操作 ' + name)
    }
  })
  const runtime = createBridge()
  const { loggerService } = await import('@logger')
  loggerService.initWindowSource('MainWindow')
  install(runtime.bridge)
  ;(await import('../model')).install(runtime.bridge)
  const preferences = await import('../preferences')
  preferences.install(runtime.bridge)
  const library = await import('../library')
  library.install(runtime.bridge)
  await runtime.start()
  await (await import('@renderer/i18n/resolver')).initI18n()
  const chat = await import('../chat')
  chat.install(runtime.bridge)
}, 20000)

afterEach(async () => {
  cleanup()
  const { preferenceService } = await import('@data/PreferenceService')
  preferenceService.clearCache()
  clearMocks()
  window.dispatchEvent(new Event('pagehide'))
  vi.unstubAllGlobals()
})

test('原版自定义服务商编辑器和添加模型表单保存密钥状态、视觉、工具和参数', async () => {
  const user = userEvent.setup()
  const { useProviderEditor } = await import('@renderer/pages/settings/ProviderSettings/ProviderList/useProviderEditor')
  const { default: ProviderEditorDrawer } =
    await import('@renderer/pages/settings/ProviderSettings/ProviderList/ProviderEditorDrawer')
  const { default: AddModelFormPanel } =
    await import('@renderer/pages/settings/ProviderSettings/ModelList/ModelDrawer/AddModelFormPanel')
  let id = ''
  const hook = renderHook(() =>
    useProviderEditor({
      onProviderCreated: (provider) => {
        id = provider
      }
    })
  )
  act(() => hook.result.current.startAdd())
  const editor = hook.result.current
  const drawer = render(
    <ProviderEditorDrawer open mode={editor.mode} onClose={editor.cancel} onSubmit={editor.submit} />
  )
  await user.type(await screen.findByPlaceholderText('例如 OpenAI'), '本机服务')
  await user.type(screen.getByLabelText(/^OpenAI$/), endpoint)
  await user.type(screen.getByPlaceholderText('输入 API 密钥'), 'synthetic-value')
  await user.click(screen.getByRole('button', { name: '添加' }))
  await waitFor(() => expect(id).toBeTruthy())
  drawer.unmount()
  expect((await getProvider(id)).apiKeys).toHaveLength(1)
  expect(JSON.stringify(records)).not.toContain('synthetic-value')
  let created: string[] = []
  const form = render(
    <AddModelFormPanel
      providerId={id}
      prefill={null}
      onCancel={() => {}}
      onSuccess={(models) => {
        created = models
      }}
    />
  )
  await user.type(await screen.findByLabelText('模型 ID'), 'lab/vision')
  await user.click(screen.getByRole('button', { name: '更多设置' }))
  await user.click(screen.getByRole('button', { name: '视觉' }))
  await user.click(screen.getByRole('button', { name: '工具' }))
  await user.click(screen.getByRole('button', { name: /上下文窗口: 200K/ }))
  await user.click(screen.getByRole('button', { name: /最大输出 Token: 32K/ }))
  await user.click(screen.getByRole('button', { name: '添加模型' }))
  await waitFor(() => expect(created).toEqual([id + '::lab/vision']))
  expect(await getModelConfig(created[0])).toMatchObject({
    protocol: 'chat',
    endpoint: endpoint + '/v1',
    tools: true,
    vision: true,
    maxTokens: 32768,
    contextWindow: 200000
  })
  form.unmount()
  const { default: EditModelDrawer } =
    await import('@renderer/pages/settings/ProviderSettings/ModelList/ModelDrawer/EditModelDrawer')
  const editModel = render(
    <EditModelDrawer open providerId={id} model={await getModel(created[0])} onClose={() => {}} />
  )
  const vision = await screen.findByRole('button', { name: '视觉' })
  expect(vision.getAttribute('aria-pressed')).toBe('true')
  await user.click(vision)
  await waitFor(async () => expect((await getModelConfig(created[0])).vision).toBe(false))
  await user.click(vision)
  await waitFor(async () => expect((await getModelConfig(created[0])).vision).toBe(true))
  editModel.unmount()
  const { default: KeyDrawer } =
    await import('@renderer/pages/settings/ProviderSettings/ConnectionSettings/ProviderApiKeyListDrawer')
  const keyDrawer = render(<KeyDrawer providerId={id} open onClose={() => {}} />)
  const edit = await screen.findByRole('button', { name: '编辑' })
  expect(keyReads).toBe(0)
  expect(screen.queryByText('synthetic-value')).toBeNull()
  await user.click(screen.getByRole('button', { name: '显示密钥' }))
  expect(await screen.findByText('synthetic-value')).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '隐藏密钥' }))
  expect(screen.queryByText('synthetic-value')).toBeNull()
  const copied = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue(undefined)
  await user.click(screen.getByRole('button', { name: '复制' }))
  await waitFor(() => expect(copied).toHaveBeenCalledExactlyOnceWith('synthetic-value'))
  copied.mockRestore()
  expect(screen.queryByText('synthetic-value')).toBeNull()
  await user.click(edit)
  const keyInput = screen.getByPlaceholderText<HTMLInputElement>('已保存')
  expect(keyInput.value).toBe('')
  await user.type(keyInput, 'synthetic-replacement')
  await user.click(screen.getByRole('button', { name: '保存' }))
  await waitFor(() => expect(keyWrites.at(-1)?.[0].key).toBe('synthetic-replacement'))
  expect(JSON.stringify(records)).not.toContain('synthetic-replacement')
  keyDrawer.unmount()
  const { default: ProviderHeader } =
    await import('@renderer/pages/settings/ProviderSettings/components/ProviderHeader')
  const header = render(<ProviderHeader providerId={id} />)
  await user.click(await screen.findByRole('switch'))
  await waitFor(async () => expect((await getProvider(id)).isEnabled).toBe(true))
  header.unmount()
  const { useDefaultModel } = await import('@renderer/hooks/useModel')
  const { useTopicMutations } = await import('@renderer/hooks/useTopic')
  const defaults = renderHook(() => ({ ...useDefaultModel(), ...useTopicMutations() }))
  await act(async () => {
    await defaults.result.current.setDefaultModel(await getModel(created[0]))
  })
  await waitFor(() => expect(defaults.result.current.defaultModel?.id).toBe(created[0]))
  expect(await getDefaultModelId()).toBe(created[0])
  await act(async () => {
    const topic = await defaults.result.current.createTopic({})
    expect(topic.modelId).toBe(created[0])
    await window.api.ipcApi.request('ai.stream.open', {
      trigger: 'submit-message',
      topicId: topic.id,
      targetMode: 'active-path',
      userMessageParts: [{ type: 'text', text: '测试' }]
    })
  })
  expect(sent.at(-1)?.[0]).toMatchObject({
    model: 'lab/vision',
    endpoint: endpoint + '/v1',
    maxTokens: 32768,
    contextWindow: 200000,
    tools: true,
    vision: true
  })
}, 20000)

test('前端初始显示与发送的模型一致，切换助手或话题后保留话题自己的模型', async () => {
  const { useAssistant } = await import('@renderer/hooks/useAssistant')
  const { useTopicById, useTopicMutations } = await import('@renderer/hooks/useTopic')
  const hook = renderHook(
    (id: string) => {
      const { topic } = useTopicById(id)
      const current = useAssistant(topic?.assistantId, { loadDefaultModel: !!topic, topicModelId: topic?.modelId })
      return { ...current, topic, ...useTopicMutations() }
    },
    { initialProps: 'one' }
  )
  async function check(topic: string, model: ModelConfig) {
    await waitFor(() => expect(hook.result.current.model?.apiModelId).toBe(model.model))
    const before = sent.length
    await window.api.ipcApi.request('ai.stream.open', {
      trigger: 'submit-message',
      topicId: topic,
      targetMode: 'active-path',
      userMessageParts: [{ type: 'text', text: '测试' }]
    })
    expect(sent).toHaveLength(before + 1)
    expect(sent.at(-1)?.[0]).toMatchObject({ id: model.id, model: model.model, endpoint: model.endpoint })
  }
  await check('one', defaultModel)
  await act(async () => {
    await hook.result.current.updateTopic('one', { modelId: 'openai::gpt-6.3-astra' })
  })
  await check('one', alternate)
  await act(async () => {
    await hook.result.current.updateTopic('one', { assistantId: 'second' })
  })
  await waitFor(() => expect(hook.result.current.assistant?.id).toBe('second'))
  await check('one', alternate)
  hook.rerender('two')
  await check('two', defaultModel)
  hook.rerender('one')
  await check('one', alternate)
  await act(async () => {
    await hook.result.current.updateTopic('one', { modelId: null })
  })
  await check('one', defaultModel)
  await act(async () => {
    await hook.result.current.updateAssistant({ modelId: 'openai::gpt-6.3-astra' })
  })
  await check('one', alternate)
  await act(async () => {
    await hook.result.current.updateAssistant({ modelId: null })
  })
  await waitFor(() => expect(hook.result.current.isModelMissing).toBe(true))
  const before = sent.length
  const submit = {
    trigger: 'submit-message' as const,
    topicId: 'one',
    targetMode: 'active-path' as const,
    userMessageParts: [{ type: 'text' as const, text: '测试' }]
  }
  expect(await window.api.ipcApi.request('ai.stream.open', submit)).toMatchObject({
    ok: false,
    error: { message: expect.stringContaining('选择模型') }
  })
  expect(sent).toHaveLength(before)
  await window.api.ipcApi.request('ai.stream.open', { ...submit, mentionedModelIds: ['openai::gpt-6.3-astra'] })
  expect(sent.at(-1)?.[0].id).toBe(alternate.id)
  expect(sent).toHaveLength(before + 1)
  await act(async () => {
    await hook.result.current.updateTopic('one', { assistantId: null, modelId: null })
  })
  await waitFor(() => expect(hook.result.current.topic?.assistantId).toBeUndefined())
  await check('one', defaultModel)
}, 20000)

test('首次保存只用第一条密钥引用检测模型，不向检测请求转发输入框明文', async () => {
  const user = userEvent.setup()
  const { default: Setup } =
    await import('@renderer/pages/settings/ProviderSettings/ConnectionSettings/ProviderApiSetupDialog')
  render(
    <SWRConfig value={{ provider: () => new Map() }}>
      <Setup providerId="openrouter" initialStep="api-key" onClose={() => {}} />
    </SWRConfig>
  )
  await user.type(await screen.findByLabelText('API 密钥'), 'sample-first,sample-second')
  await user.click(screen.getByRole('button', { name: '下一步' }))
  await user.click(await screen.findByRole('button', { name: '添加所选模型' }))
  await screen.findByRole('button', { name: '完成' })
  expect(keys).toHaveLength(2)
  expect(checkedKeys).toEqual([keys[0].key])
  expect(JSON.stringify([checkedKeys, records])).not.toContain('sample-')
}, 15000)

test('切换服务商后新查询完成前不返回上一家的密钥引用', async () => {
  const { useProviderApiKeys } = await import('@renderer/hooks/useProvider')
  keys = [{ id: 'sample', key: 'RS-KEYCHAIN-sample', isEnabled: true }]
  const hook = renderHook((id) => useProviderApiKeys(id), {
    initialProps: 'openrouter',
    wrapper: ({ children }) => <SWRConfig value={{ provider: () => new Map() }}>{children}</SWRConfig>
  })
  await waitFor(() => expect(hook.result.current.data?.keys).toHaveLength(1))
  hook.rerender('openai')
  expect(hook.result.current.data).toBeUndefined()
  await waitFor(() => expect(hook.result.current.data?.keys).toEqual([]))
})

test('请求配置保存后重开只显示头名称，显式查看、隐藏与删除均不向普通设置写入值', async ({ onTestFinished }) => {
  const { DataApiDevtools } = await import('@data/utils/dataApiDevtools')
  const recorded = vi.spyOn(DataApiDevtools, 'recordStart')
  onTestFinished(() => recorded.mockRestore())
  const user = userEvent.setup()
  const { default: Drawer } =
    await import('@renderer/pages/settings/ProviderSettings/ConnectionSettings/ProviderCustomHeaderDrawer')
  const open = () => {
    const close = vi.fn()
    const view = render(
      <SWRConfig value={{ provider: () => new Map() }}>
        <Drawer providerId="openrouter" open onClose={close} />
      </SWRConfig>
    )
    return { close, ...view }
  }
  const first = open()
  await screen.findByDisplayValue(defaultModel.endpoint)
  const add = screen.getByRole('button', { name: '添加请求头' })
  await user.click(add)
  await user.type(screen.getByLabelText('名称'), 'X-Test')
  await user.type(screen.getByLabelText('值'), 'isolated-value')
  await user.click(screen.getByRole('button', { name: '保存' }))
  await waitFor(() => expect(first.close).toHaveBeenCalledTimes(1))
  expect(storedHeaders['X-Test']).toBe('isolated-value')
  const edits = recorded.mock.calls.filter(
    ([request]) => request.method === 'PATCH' && request.path === '/providers/openrouter'
  )
  expect(edits).toHaveLength(1)
  expect(edits[0][0].body).toBeUndefined()
  expect(JSON.stringify([records, await getProvider('openrouter')])).not.toContain('isolated-value')
  first.unmount()

  const second = open()
  await screen.findByDisplayValue('X-Test')
  expect(screen.queryByDisplayValue('isolated-value')).toBeNull()
  await user.click(screen.getByRole('button', { name: '显示密钥' }))
  await screen.findByDisplayValue('isolated-value')
  await user.click(screen.getByRole('button', { name: '隐藏密钥' }))
  await waitFor(() => expect(screen.queryByDisplayValue('isolated-value')).toBeNull())
  await user.click(screen.getByRole('button', { name: '切换为 JSON 编辑' }))
  const draft = screen.getByLabelText<HTMLTextAreaElement>('自定义请求头')
  expect(draft.value).not.toContain('isolated-value')
  await user.clear(draft)
  await user.click(screen.getByRole('button', { name: '保存' }))
  await waitFor(() => expect(second.close).toHaveBeenCalledTimes(1))
  expect(storedHeaders).toEqual({})
}, 15000)
