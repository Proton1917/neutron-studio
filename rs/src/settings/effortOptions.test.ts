import { expect, test } from 'vitest'

import type { ModelConfig, Protocol } from '../types'
import { effortOptions } from './effortOptions'

function options(protocol: Protocol, model: string) {
  return new Map(effortOptions({ protocol, model } as ModelConfig).map((option) => [option.value, option.label]))
}

test('不同路由只显示可传给模型的推理档位', () => {
  expect(options('openRouter', 'deepseek/deepseek-v4.1-flash-1214').has('xhigh')).toBe(false)
  expect(options('openRouter', 'x-ai/grok-4.7').has('none')).toBe(false)
  expect(options('xai', 'grok-4.7').has('xhigh')).toBe(true)
  expect(options('responses', 'gpt-6.2-sol').has('none')).toBe(false)
  expect(options('openRouter', 'openai/gpt-5.6').has('pro')).toBe(false)
  expect(options('responses', 'gpt-5.6').has('pro')).toBe(true)
  expect(options('responses', 'gpt-5.4').has('max')).toBe(false)
  expect(options('openRouter', 'openai/gpt-6.3-astra').get('pro')).toBe('Pro')
})

test('Sonnet 5.5 的最低档保留工具间思考，不把 5.6 或 Opus 5.5 标为可关闭', () => {
  expect(options('anthropic', 'claude-sonnet-5-5').get('none')).toContain('工具间')
  expect(options('anthropic', 'claude-sonnet-5.6').has('none')).toBe(false)
  expect(options('anthropic', 'claude-opus-5-5').has('none')).toBe(false)
  expect(options('anthropic', 'claude-sonnet-4-6').has('max')).toBe(true)
  expect(options('anthropic', 'claude-3-5-haiku-20241022').has('high')).toBe(false)
})
