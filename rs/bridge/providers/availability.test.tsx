// @vitest-environment jsdom
import type { Channel } from '@tauri-apps/api/core'
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'

import type { ModelConfig } from '../../src/types'
import { createBridge } from '../runtime'
import { getDefaultModelId, getModelConfig, install, listProviders } from './index'

const row: ModelConfig = {
  id: 'router-flash',
  protocol: 'openRouter',
  endpoint: 'https://service.invalid/v1',
  name: '样本',
  model: 'sample',
  tools: false,
  vision: false,
  pdf: false,
  contextWindow: null,
  temperature: null,
  effort: null,
  provider: null,
  maxTokens: null,
  maxToolRounds: 100,
  retries: 0
}
const uid = 'openrouter::sample'
const api = '/providers/openrouter/api-keys'
const second = {
  ...row,
  id: 'astra',
  protocol: 'responses',
  model: 'gpt-6.3-astra',
  endpoint: 'https://second.invalid/v1'
}
const pending = new Map<string, Channel<{ Ok: { latency: number } } | { Err: string }>>()
let status: ReturnType<typeof Promise.withResolvers<boolean>>
let approval: ReturnType<typeof Promise.withResolvers<never[]>>
let attempts = 0
let reads = 0
let available = false
const stages: string[] = []
let directory: ReturnType<typeof Promise.withResolvers<unknown[]>>

beforeEach(async () => {
  pending.clear()
  stages.length = 0
  directory = Promise.withResolvers<unknown[]>()
  status = Promise.withResolvers<boolean>()
  approval = Promise.withResolvers<never[]>()
  attempts = 0
  reads = 0
  available = false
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
    const input = args as any
    switch (name) {
      case 'library_index':
        return { topicId: null }
      case 'get_settings':
        return { defaultModel: row.id, models: [row, second], proxy: '' }
      case 'read_records':
        return input.key ? null : { 'app.language': 'zh-CN' }
      case 'apply_window_appearance':
      case 'patch_records':
        return
      case 'has_api_key':
        return status.promise
      case 'list_provider_models':
        stages.push(input.source.kind)
        return directory.promise
      case 'provider_keys':
        reads++
        if (!available) throw '暂时无法读取，请稍后重试'
        return []
      case 'update_provider_keys':
        attempts++
        return approval.promise
      case 'check_provider_model':
        pending.set(input.requestId, input.reply)
        return
      case 'cancel_provider_check':
        pending.get(input.requestId)?.onmessage({ Err: '模型检测已取消' })
        pending.delete(input.requestId)
        return
      default:
        throw new Error('未配置测试操作 ' + name)
    }
  })
  const { bridge, start } = createBridge()
  install(bridge)
  ;(await import('../preferences')).install(bridge)
  ;(await import('../model')).install(bridge)
  ;(await import('@logger')).loggerService.initWindowSource('MainWindow')
  await start()
}, 15000)

afterEach(() => {
  status.resolve(false)
  approval.resolve([])
  directory.resolve([])
  cleanup()
  window.dispatchEvent(new Event('pagehide'))
  clearMocks()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

test('并行状态读取未返回时可选择默认模型，读取失败与尚未配置分开显示', async () => {
  expect(await getDefaultModelId()).toBe(uid)
  expect((await listProviders()).some((p) => p.id === 'openrouter')).toBe(true)
  status.reject(new Error('已锁定'))
  await (await import('@renderer/i18n/resolver')).initI18n()
  const { default: ApiKey } = await import('@renderer/pages/settings/ProviderSettings/ConnectionSettings/ApiKey')
  const { ApiKeyProvider } =
    await import('@renderer/pages/settings/ProviderSettings/hooks/providerSetting/useAuthenticationApiKey')
  const user = userEvent.setup()
  render(
    <ApiKeyProvider
      value={{
        serverApiKey: '',
        inputApiKey: '',
        setInputApiKey: () => {},
        commitInputApiKeyNow: async () => {},
        hasPendingSync: false
      }}>
      <ApiKey providerId="openrouter" />
    </ApiKeyProvider>
  )
  expect((await screen.findByRole('alert')).textContent).toContain('暂时无法读取')
  expect(screen.queryByText('添加 API 密钥')).toBeNull()
  available = true
  await user.click(screen.getByRole('button', { name: '重试' }))
  await screen.findByText('添加 API 密钥')
  expect(screen.queryByRole('alert')).toBeNull()
}, 15000)

test('显式修改只提交一次，等待期间不发请求或排队改写，完成后恢复', async () => {
  const { DataApiService } = await import('@data/DataApiService')
  const service = new DataApiService()
  vi.useFakeTimers()
  const write = service.put(api, { body: { keys: [] } })
  await vi.advanceTimersByTimeAsync(16000)
  expect(attempts).toBe(1)
  expect(reads).toBe(0)
  expect(await getDefaultModelId()).toBe(uid)
  await expect(getModelConfig(uid)).rejects.toThrow('正在更新')
  await expect(service.put(api, { body: { keys: [] } })).rejects.toThrow('正在更新')
  approval.resolve([])
  await write
  expect(attempts).toBe(1)
  expect((await getModelConfig(uid)).id).toBe(row.id)
})

test('设置中的检测取消只通知对应任务，取消发生在配置加载前时不启动检测', async () => {
  const { checkApi } = await import('@renderer/pages/settings/ProviderSettings/utils/healthCheck')
  const first = new AbortController()
  const second = new AbortController()
  const a = checkApi(uid, { signal: first.signal })
  await vi.waitFor(() => expect(pending.size).toBe(1))
  const b = checkApi(uid, { signal: second.signal })
  await vi.waitFor(() => expect(pending.size).toBe(2))
  first.abort()
  await expect(a).rejects.toThrow()
  expect(pending.size).toBe(1)
  pending
    .values()
    .next()
    .value!.onmessage({ Ok: { latency: 12 } })
  await expect(b).resolves.toEqual({ latency: 12 })
  pending.clear()
  const final = new AbortController()
  const early = checkApi(uid, { signal: final.signal })
  final.abort()
  await expect(early).rejects.toThrow()
  expect(pending.size).toBe(0)
})

test('模型目录在原请求过期后返回时，不再开始后续上游查询', async () => {
  const { DataApiService } = await import('@data/DataApiService')
  const service = new DataApiService()
  vi.useFakeTimers()
  const result = service.get('/providers/openrouter/models/sample/routes').catch((error) => error)
  await vi.waitFor(() => expect(stages).toEqual(['models']))
  await vi.advanceTimersByTimeAsync(12500)
  expect(await result).toMatchObject({ code: 'TIMEOUT' })
  directory.resolve([{ id: 'sample', endpoints: ['/api/v1/chat/completions'] }])
  await vi.advanceTimersByTimeAsync(100)
  expect(stages).toEqual(['models'])
})
