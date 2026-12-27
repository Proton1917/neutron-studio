import * as z from 'zod'

import { REASONING_EFFORT_ORDER } from '@cherrystudio/provider-registry'
import {
  createUniqueModelId,
  ENDPOINT_TYPE,
  MODALITY,
  MODEL_CAPABILITY,
  type EndpointType,
  type Model,
  type ModelCapability
} from '@shared/data/types/model'
import { deriveModelGroupName } from '@shared/utils/model'

const positive = z.number().int().positive().nullish()
const rates = z.object({
  prompt: z.string(),
  completion: z.string(),
  input_cache_read: z.string().optional(),
  input_cache_write: z.string().optional()
})
const entry = z.object({
  id: z.string().trim().min(1),
  name: z.string().nullish(),
  display_name: z.string().nullish(),
  owned_by: z.string().nullish(),
  description: z.string().nullish(),
  context_length: positive,
  max_input_tokens: positive,
  max_output_tokens: positive,
  endpoints: z.array(z.string()).nullish(),
  top_provider: z.object({ max_prompt_tokens: positive, max_completion_tokens: positive }).nullish(),
  architecture: z.object({ input_modalities: z.array(z.string()), output_modalities: z.array(z.string()) }).nullish(),
  supported_parameters: z.array(z.string()).nullish(),
  reasoning: z
    .object({
      mandatory: z.boolean().optional(),
      supported_efforts: z.array(z.string()).optional(),
      default_effort: z.string().nullish()
    })
    .nullish(),
  pricing: rates.nullish().catch(undefined)
})

export function protocols(paths?: string[] | null): EndpointType[] {
  if (!paths) return [ENDPOINT_TYPE.OPENAI_CHAT_COMPLETIONS]
  const types: EndpointType[] = []
  if (paths.includes('/api/v1/chat/completions')) types.push(ENDPOINT_TYPE.OPENAI_CHAT_COMPLETIONS)
  if (paths.includes('/api/v1/responses')) types.push(ENDPOINT_TYPE.OPENAI_RESPONSES)
  if (paths.includes('/api/v1/messages')) types.push(ENDPOINT_TYPE.ANTHROPIC_MESSAGES)
  return types
}

function price(value?: string) {
  if (!value?.trim() || !Number.isFinite(Number(value)) || Number(value) < 0) return undefined
  return { currency: 'USD' as const, perMillionTokens: Number(value) * 1_000_000 }
}

function routerFields(row: z.infer<typeof entry>): Partial<Model> {
  const inputs = row.architecture?.input_modalities ?? []
  const supported = row.supported_parameters ?? []
  const capabilities: ModelCapability[] = []
  if (row.reasoning || supported.includes('reasoning')) capabilities.push(MODEL_CAPABILITY.REASONING)
  if (supported.includes('tools')) capabilities.push(MODEL_CAPABILITY.FUNCTION_CALL)
  if (supported.includes('structured_outputs')) capabilities.push(MODEL_CAPABILITY.STRUCTURED_OUTPUT)
  if (inputs.includes('file')) capabilities.push(MODEL_CAPABILITY.FILE_INPUT)
  if (inputs.includes('image')) capabilities.push(MODEL_CAPABILITY.IMAGE_RECOGNITION)
  if (inputs.includes('audio')) capabilities.push(MODEL_CAPABILITY.AUDIO_RECOGNITION)
  if (inputs.includes('video')) capabilities.push(MODEL_CAPABILITY.VIDEO_RECOGNITION)
  const advertised = row.reasoning?.supported_efforts ?? []
  const values = REASONING_EFFORT_ORDER.filter((e) => e !== 'auto' && e !== 'none' && advertised.includes(e))
  const toggle = !row.reasoning?.mandatory && advertised.includes('none')
  const defaultEffort = row.id.startsWith('@preset/')
    ? undefined
    : values.find((e) => e === row.reasoning?.default_effort)
  const controls: NonNullable<NonNullable<Model['reasoning']>['controls']> = []
  if (values.length) controls.push({ kind: 'effort', values, default: defaultEffort })
  if (toggle) controls.push({ kind: 'toggle' })
  const input = price(row.pricing?.prompt)
  const output = price(row.pricing?.completion)
  return {
    capabilities,
    availableChatEndpoints: protocols(row.endpoints),
    inputModalities: [MODALITY.TEXT, MODALITY.IMAGE, MODALITY.AUDIO, MODALITY.VIDEO].filter((m) => inputs.includes(m)),
    outputModalities: [MODALITY.TEXT],
    reasoning: controls.length
      ? { controls, selectableEfforts: toggle ? ['none', ...values] : values, defaultEffort }
      : undefined,
    pricing:
      input && output
        ? {
            input,
            output,
            cacheRead: price(row.pricing?.input_cache_read),
            cacheWrite: price(row.pricing?.input_cache_write)
          }
        : undefined
  }
}

export function catalogModels(providerId: string, rows: unknown[]): Partial<Model>[] {
  const models: Partial<Model>[] = []
  const seen = new Set<string>()
  for (const raw of rows) {
    const parsed = entry.safeParse(raw)
    if (!parsed.success) continue
    const row = parsed.data
    const handle = row.id.replace(/[?#]/g, '')
    if (!handle || seen.has(handle)) continue
    seen.add(handle)
    const chat =
      providerId === 'openrouter' &&
      row.architecture &&
      row.architecture.input_modalities.includes('text') &&
      row.architecture.output_modalities.length === 1 &&
      row.architecture.output_modalities[0] === 'text'
    models.push({
      id: createUniqueModelId(providerId, handle),
      providerId,
      apiModelId: row.id,
      name: row.display_name || row.name || row.id,
      group: deriveModelGroupName(row.id) ?? providerId,
      description: row.description ?? undefined,
      ownedBy: row.owned_by ?? (providerId === 'anthropic' ? 'anthropic' : undefined),
      contextWindow: row.context_length ?? undefined,
      maxInputTokens: row.top_provider?.max_prompt_tokens ?? row.max_input_tokens ?? undefined,
      maxOutputTokens: row.top_provider?.max_completion_tokens ?? row.max_output_tokens ?? undefined,
      supportsStreaming: true,
      isEnabled: true,
      isHidden: false,
      capabilities: [],
      ...(chat ? routerFields(row) : {})
    })
  }
  if (rows.length && !models.length) throw new Error('供应商模型列表缺少可识别的模型 ID，请检查接口')
  return models
}

export const presetSchema = z.object({
  model: z.string().nullish(),
  models: z.array(z.string()).nullish(),
  only: z.array(z.string()).nullish(),
  ignore: z.array(z.string()).nullish()
})

const endpointsSchema = z.array(z.object({ tag: z.string(), provider_name: z.string(), status: z.number() }))

export function commonUpstreams(responses: unknown[], filter: z.infer<typeof presetSchema>) {
  const routes = responses.map((data) => {
    const map = new Map<string, string>()
    for (const ep of endpointsSchema.parse(data)) {
      if (ep.status !== 0) continue
      const tag = ep.tag.toLowerCase()
      const match = (name: string) => tag === name.toLowerCase() || tag.startsWith(name.toLowerCase() + '/')
      if (filter.ignore?.some(match) || (filter.only?.length && !filter.only.some(match))) continue
      const base = tag.split('/')[0]
      const id = filter.only?.find(match)?.toLowerCase() ?? base
      map.set(id, id === base ? ep.provider_name : ep.tag)
    }
    return map
  })
  return [...(routes[0] ?? [])]
    .filter(([id]) => routes.every((r) => r.has(id)))
    .map(([id, name]) => ({ id, name }))
    .sort((a, b) => a.name.localeCompare(b.name))
}
