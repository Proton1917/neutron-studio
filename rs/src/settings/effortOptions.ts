import type { ModelConfig } from '../types'

const LABELS: Record<string, string> = {
  '': '模型默认',
  none: '关闭',
  minimal: '极低',
  low: '低',
  medium: '中',
  high: '高',
  xhigh: '极高',
  max: '最高',
  pro: 'Pro'
}

const OPENAI_PRO = new Set([
  'o3',
  'gpt-5',
  'gpt-5.2',
  'gpt-5.4',
  'gpt-5.5',
  'gpt-5.6',
  'gpt-5.6-sol',
  'gpt-5.6-terra',
  'gpt-5.6-luna',
  'gpt-6-astra',
  'gpt-6-sol',
  'gpt-6-luna',
  'gpt-6.1-sol',
  'gpt-6.1-terra',
  'gpt-6.2-astra',
  'gpt-6.2-sol'
])

export function isAstra({ protocol, model }: ModelConfig) {
  return (
    (protocol === 'responses' && ['gpt-6.3-astra', 'openai/gpt-6.3-astra'].includes(model)) ||
    (protocol === 'openRouter' && model === 'openai/gpt-6.3-astra')
  )
}

const STANDARD = ['low', 'medium', 'high']
const EXTENDED = [...STANDARD, 'xhigh', 'max']
const BETWEEN_TOOLS = /^claude-sonnet-5[.-]5(?:-|$)/
const NO_SAMPLING = /^gpt-6(?:\.1-(?:sol|terra)|\.2-(?:astra|sol)|\.3-astra|-astra)$/

function openAIEfforts(id: string) {
  if (/^gpt-4(?:o|\.1)?(?:-|$)/.test(id)) return []
  if (/^gpt-6(?:\.1-sol|\.2-(?:astra|sol)|\.3-astra|-astra)(?:-|$)/.test(id)) return EXTENDED
  if (/^gpt-(?:6|5\.6)(?:[.-]|$)/.test(id)) return ['none', ...EXTENDED]
  if (/^gpt-5\.\d+-pro(?:-|$)/.test(id)) return ['medium', 'high', 'xhigh']
  if (/^gpt-5-pro(?:-|$)/.test(id)) return ['high']
  if (/^gpt-5\.1(?:-|$)/.test(id)) return ['none', ...STANDARD]
  if (/^gpt-5\.\d+/.test(id)) return ['none', ...STANDARD, 'xhigh']
  if (/^gpt-5(?:-|$)/.test(id)) return ['minimal', ...STANDARD]
  if (/^(?:o[134]|gpt-oss)(?:-|$)/.test(id)) return STANDARD
  return ['none', 'minimal', ...EXTENDED]
}

function efforts(config: ModelConfig): string[] {
  const { protocol, model } = config
  const router = protocol === 'openRouter'
  const slug = router ? model.replace(/^[^/]+\//, '') : model
  if (isAstra(config)) return [...EXTENDED, 'pro']
  if (protocol === 'deepSeek' || (router && /^deepseek\/deepseek-(?:v4|flash)/.test(model))) {
    return ['none', 'low', 'high', 'max']
  }
  if (protocol === 'xai' || (router && model.startsWith('x-ai/grok-'))) {
    if (slug.includes('non-reasoning')) return []
    if (/^grok-4[.-][67](?:-|$)/.test(slug)) return [...STANDARD, 'xhigh']
    if (/^grok-4[.-]5(?:-|$)/.test(slug)) return STANDARD
    if (/^grok-4[.-]3(?:-|$)/.test(slug)) return ['none', ...STANDARD]
    if (slug.startsWith('grok-3-mini')) return ['low', 'high']
    return []
  }
  if (protocol === 'anthropic' || (router && model.startsWith('anthropic/claude-'))) {
    const id = slug.replaceAll('.', '-')
    if (/^claude-3-(?:5-|haiku|sonnet|opus)/.test(id)) return []
    if (/^claude-(?:opus|sonnet)-4-6(?:-|$)/.test(id)) return ['none', ...STANDARD, 'max']
    if (
      /^claude-(?:opus-4-[78]|(?:opus|sonnet)-5$|haiku-5-5)/.test(id) ||
      (protocol === 'anthropic' && BETWEEN_TOOLS.test(id))
    )
      return ['none', ...EXTENDED]
    if (/^claude-(?:opus|sonnet|mythos|fable)-5(?:-|$)/.test(id) || id === 'claude-mythos-preview') return EXTENDED
    if (/^claude-(?:fable|mythos)-/.test(id)) return [...STANDARD, 'max']
    return ['none', ...STANDARD]
  }
  const id = model.replace(/^openai\//, '')
  const values = openAIEfforts(id)
  const supportsPro = protocol === 'responses' || (router && model.startsWith('openai/') && id !== 'gpt-5.6')
  return supportsPro && OPENAI_PRO.has(id) ? [...values, 'pro'] : values
}

export function temperatureHint({ protocol, model, effort }: ModelConfig) {
  if ((protocol === 'responses' || protocol === 'openRouter') && NO_SAMPLING.test(model.replace(/^openai\//, ''))) {
    return '此模型不支持'
  }
  if (protocol === 'anthropic') {
    if (/^claude-(?:opus|sonnet|haiku|fable|mythos)-(?:4[.-][78]|5|latest|preview)(?:[.-]|$)/.test(model))
      return '此模型不支持'
    if (effort && effort !== 'none') return '关闭思考后可设置'
  }
  if (protocol === 'deepSeek' && effort !== 'none') return '关闭思考后可设置'
  return ''
}

export function effortOptions(config: ModelConfig): { value: string; label: string }[] {
  const betweenTools = config.protocol === 'anthropic' && BETWEEN_TOOLS.test(config.model)
  return ['', ...efforts(config)].map((value) => ({
    value,
    label: betweenTools && value === 'none' ? '仅工具间思考' : LABELS[value]
  }))
}
