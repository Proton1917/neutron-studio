// @vitest-environment jsdom
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { act, cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactElement } from 'react'
import { afterAll, afterEach, beforeAll, expect, test, vi } from 'vitest'

import { rsUnavailable } from '@renderer/utils/rsAvailability'

import { install as installPreferences } from '../preferences'
import { createBridge } from '../runtime'
import { install } from './index'

const requests: string[] = []
const enumerate = vi.fn(async () => [])
const microphone = vi.fn(async () => {
  throw new Error('不应请求麦克风')
})

beforeAll(async () => {
  vi.stubGlobal('scrollTo', vi.fn())
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }))
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
  )
  Object.defineProperty(navigator, 'mediaDevices', {
    configurable: true,
    value: { enumerateDevices: enumerate, getUserMedia: microphone }
  })
  mockIPC((command, input) => {
    const { scope } = input as { scope?: string }
    if (command === 'read_records') {
      if (scope === 'preferences') return { 'app.language': 'zh-CN' }
      if (scope === 'providers') return { models: {}, order: [], providers: { openai: { id: 'openai', apiKeys: [] } } }
      return {}
    }
    if (command === 'get_settings')
      return {
        defaultModel: 'example',
        proxy: null,
        models: [{ id: 'example', model: 'example', protocol: 'responses', endpoint: 'https://api.openai.com/v1' }]
      }
    if (command === 'apply_window_appearance') return
    if (command === 'library_index') return { topicId: 'math' }
    throw new Error(command)
  })
  const runtime = createBridge()
  expect(rsUnavailable('voice')).toBeUndefined()
  installPreferences(runtime.bridge)
  install(runtime.bridge)
  runtime.bridge.expose('shortcut', { onRegistrationConflict: () => () => {} })
  runtime.bridge.rpc('system.mac.screen_capture_status', () => 'not-determined')
  runtime.bridge.rpc('app.get_info', () => ({ appDataPath: '/example/data', logsPath: '/example/logs' }))
  runtime.bridge.rpc('app.cache_cleanup.inspect', () => ({ results: [{ size: { bytes: null } }] }))

  await runtime.start()
  const { preferenceService } = await import('@data/PreferenceService')
  await preferenceService.preloadAll()
  const { initI18n } = await import('@renderer/i18n/resolver')
  await initI18n()
  const ipc = window.api.ipcApi.request
  const data = window.api.dataApi.request
  window.api.ipcApi.request = (route, ...args) => {
    requests.push(route)
    return ipc(route, ...args)
  }
  window.api.dataApi.request = (request) => {
    requests.push(request.path)
    return data(request)
  }
})

afterEach(() => {
  cleanup()
  requests.length = 0
})

afterAll(() => {
  window.dispatchEvent(new Event('pagehide'))
  Reflect.deleteProperty(navigator, 'mediaDevices')
  clearMocks()
  vi.unstubAllGlobals()
})

async function page(content: ReactElement) {
  const routeTree = createRootRoute({ component: () => content })
  const router = createRouter({ routeTree, history: createMemoryHistory({ initialEntries: ['/'] }) })
  await router.load()
  return render(<RouterProvider router={router} />)
}

test('语音配置页保留识别与朗读选项，但禁止测试麦克风并且不枚举设备', async () => {
  const { VoiceSettings } = await import('@renderer/pages/settings/VoiceSettings')
  await page(<VoiceSettings />)
  expect(await screen.findByText(/RS 暂不支持本地听写/)).toBeTruthy()
  expect(screen.getByText('语音识别')).toBeTruthy()
  expect(screen.getByText('文字朗读')).toBeTruthy()
  expect(screen.queryByText(/语言默认.*加载中/)).toBeNull()
  const testMic = screen.getByRole('button', { name: '测试麦克风' })
  expect(testMic.matches(':disabled')).toBe(true)
  await userEvent.setup().click(testMic)
  expect(enumerate).not.toHaveBeenCalled()
  expect(microphone).not.toHaveBeenCalled()
  expect(requests.some((route) => route.startsWith('ai.voice.'))).toBe(false)
})

test('手动听写与朗读只展示状态，原输入不变，也不发起会话', async () => {
  const { default: ToastHost } = await import('@renderer/components/ToastHost')
  const { dictationService, readMessageAloud } = await import('@renderer/services/voice')
  render(
    <>
      <textarea aria-label="输入" defaultValue="待发送" />
      <ToastHost />
    </>
  )
  await act(async () => {
    await dictationService.startScoped().result
  })
  expect(await screen.findByText(/RS 暂不支持本地听写/)).toBeTruthy()
  await act(async () => {
    await readMessageAloud({ messageId: 'q', parts: [{ type: 'text', text: '测试' }] })
  })
  expect(screen.getByRole<HTMLTextAreaElement>('textbox').value).toBe('待发送')
  expect(microphone).not.toHaveBeenCalled()
  expect(requests.some((route) => route.startsWith('ai.'))).toBe(false)
})

test('网关展示配置和停止状态但无法启动，配对页不请求设备和连接码', async () => {
  const { ApiGatewaySettings } = await import('@renderer/pages/settings/ToolSettings/ApiGatewaySettings')
  const { DeviceConnectionsSettings } = await import('@renderer/pages/settings/DeviceConnectionsSettings')
  const gateway = await page(<ApiGatewaySettings />)
  expect(await screen.findByText(/RS 未提供统一网关/)).toBeTruthy()
  const start = screen.getByRole('button', { name: '启动' })
  expect(start.matches(':disabled')).toBe(true)
  await userEvent.setup().click(start)
  gateway.unmount()
  await page(<DeviceConnectionsSettings />)
  expect(await screen.findByText(/RS 暂不支持配对/)).toBeTruthy()
  expect(requests.some((route) => /api[-_]gateway/.test(route))).toBe(false)
})

test('本地模型、图片 OCR 和文档转换有明确状态，处理请求失败时不声称成功', async () => {
  const { default: Ocr } = await import('@renderer/pages/settings/FileProcessingSettings/OcrSettings')
  const { default: Documents } =
    await import('@renderer/pages/settings/FileProcessingSettings/DocumentProcessingSettings')
  const { default: Models } = await import('@renderer/pages/settings/DependenciesSettings/LocalModelsSection')
  render(
    <>
      <Ocr />
      <Documents />
      <Models />
    </>
  )
  expect(await screen.findByText(/RS 暂不支持从图片中提取文字/)).toBeTruthy()
  expect(screen.getByText(/直接添加 PDF 或文本附件/)).toBeTruthy()
  expect(screen.getByText(/RS 暂不支持下载或运行本地/)).toBeTruthy()
  expect(await window.api.ipcApi.request('file_processing.start_task', { feature: 'image_to_text' })).toMatchObject({
    ok: false,
    error: { message: expect.stringContaining('OCR') }
  })
  expect(requests.some((route) => route.startsWith('local_model.'))).toBe(false)
})

test('知识库保留页面和保存对话框，原有资料不送去分析或写入', async () => {
  const { default: Knowledge } = await import('@renderer/pages/knowledge/KnowledgePage')
  const { default: Save } = await import('@renderer/components/SaveToKnowledgePopup')
  const { PopupHost } = await import('@renderer/components/PopupHost')
  render(
    <>
      <Knowledge onBaseIdChange={() => {}} />
      <PopupHost />
    </>
  )
  expect(await screen.findByText(/RS 暂不支持创建、检索或写入/)).toBeTruthy()
  expect(screen.queryByRole('button', { name: '创建知识库' })).toBeNull()
  const close = Save.showForMessages([], '知识库保存')
  await screen.findByRole('dialog', { name: '保存对话到知识库' })
  expect(screen.getByRole('button', { name: '保存' }).matches(':disabled')).toBe(true)
  await userEvent.setup().keyboard('{Escape}')
  expect(await close).toBeNull()
  expect(requests.some((route) => route.includes('knowledge'))).toBe(false)
})

test('截图开关仍可用，单独关闭自动 OCR，打开页面不请求权限或进入系统设置', async () => {
  const { default: ScreenshotSettings } = await import('@renderer/pages/settings/ScreenshotSettings/ScreenshotSettings')
  await page(<ScreenshotSettings />)
  expect(await screen.findByText(/RS 暂不支持从图片中提取文字/)).toBeTruthy()
  const capture = screen.getByRole('switch', { name: '启用截图' })
  const ocr = screen.getByRole('switch', { name: '自动识别文字' })
  expect(capture.matches(':disabled')).toBe(false)
  expect(ocr.matches(':disabled')).toBe(true)
  expect(ocr.getAttribute('aria-checked')).toBe('false')
  expect(requests).not.toContain('system.mac.request_screen_capture')
  expect(requests).not.toContain('system.mac.open_screen_capture_settings')
  expect(requests).not.toContain('local_model.get_status')
})

test('数据页可操作，进入页面只检查缓存，取消重置不触发后端操作', async () => {
  const { default: BasicDataSettings } = await import('@renderer/pages/settings/DataSettings/BasicDataSettings')
  const { PopupHost } = await import('@renderer/components/PopupHost')
  await page(
    <>
      <BasicDataSettings />
      <PopupHost />
    </>
  )
  expect(await screen.findByText('/example/data')).toBeTruthy()
  for (const name of ['备份', '恢复', '修改目录', '重置', '清除缓存']) {
    expect(screen.getByRole('button', { name }).matches(':disabled')).toBe(false)
  }
  const user = userEvent.setup()
  await user.click(screen.getByRole('button', { name: '重置' }))
  expect(await screen.findByText('重置应用数据')).toBeTruthy()
  await user.click(screen.getByRole('button', { name: '取消' }))
  expect(requests).toContain('app.cache_cleanup.inspect')
  expect(requests).not.toContain('app.cache_cleanup.run')
  expect(requests).not.toContain('app.data_reset.request')
  expect(requests).not.toContain('app.user_data_relocation.request')
})

test('助手配置保留知识库页签但不可创建，切换语言同步说明', async () => {
  const { KnowledgeCapabilityList } =
    await import('@renderer/components/resourceCatalog/dialogs/components/KnowledgeCapabilityList')
  const { default: i18n } = await import('@renderer/i18n/resolver')
  render(<KnowledgeCapabilityList selectedIds={[]} onSelectedIdsChange={() => {}} portalContainer={null} />)
  expect(await screen.findByText(/RS 暂不支持创建、检索或写入/)).toBeTruthy()
  expect(screen.getByRole('button', { name: /添加知识库/ }).matches(':disabled')).toBe(true)
  await act(async () => {
    await i18n.changeLanguage('en-US')
  })
  expect(screen.getByText(/RS cannot create, search or save/)).toBeTruthy()
  expect(requests.some((route) => route.includes('knowledge'))).toBe(false)
})
