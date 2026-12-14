import { describe, expect, it, vi } from 'vitest'

import { ENDPOINT_TYPE, type Model } from '@shared/data/types/model'

const { mockGetProvider, mockResolveEndpoint } = vi.hoisted(() => ({
  mockGetProvider: vi.fn(),
  mockResolveEndpoint: vi.fn()
}))

vi.mock('@main/data/services/ProviderService', () => ({ providerService: { getByProviderId: mockGetProvider } }))
vi.mock('../../provider/endpoint', () => ({ resolveEffectiveEndpoint: mockResolveEndpoint }))

const { resolveOutputReservation, resolveRequestedMaxOutputTokens } = await import('../resolveOutputReservation')

function makeModel(overrides: Partial<Model> = {}): Model {
  return { id: 'p::m', providerId: 'p', maxOutputTokens: 64_000, ...overrides } as Model
}

describe('resolveRequestedMaxOutputTokens', () => {
  const model = makeModel()
  it('uses the catalog ceiling when Anthropic requires max_tokens', () => {
    expect(resolveRequestedMaxOutputTokens(undefined, undefined, model, ENDPOINT_TYPE.ANTHROPIC_MESSAGES)).toBe(64_000)
  })

  it('reserves the full Flash 1214 output budget on OpenRouter', () => {
    const flash = makeModel({
      id: 'openrouter::deepseek/deepseek-v4.1-flash-1214',
      providerId: 'openrouter',
      maxOutputTokens: 393_216
    })
    expect(resolveRequestedMaxOutputTokens(undefined, undefined, flash, ENDPOINT_TYPE.OPENAI_CHAT_COMPLETIONS)).toBe(
      393_216
    )
  })

  it('keeps explicit overrides ahead of custom parameters and model defaults', () => {
    expect(resolveRequestedMaxOutputTokens(undefined, 24_000, model, ENDPOINT_TYPE.ANTHROPIC_MESSAGES)).toBe(24_000)
    expect(resolveRequestedMaxOutputTokens(32_000, 24_000, model, ENDPOINT_TYPE.ANTHROPIC_MESSAGES)).toBe(32_000)
  })
})

describe('resolveOutputReservation', () => {
  const endpoint = (endpointType: string | undefined) => mockResolveEndpoint.mockReturnValue({ endpointType })

  it('reserves nothing when no model would send max_tokens', () => {
    endpoint(ENDPOINT_TYPE.OPENAI_CHAT_COMPLETIONS)

    expect(resolveOutputReservation([makeModel()])).toBeUndefined()
  })

  // Window is taken as the MIN across compared models, so the reservation has to
  // be the MAX or the derived room would exceed what the smallest model allows.
  it('takes the largest reservation across compared models', () => {
    endpoint(ENDPOINT_TYPE.ANTHROPIC_MESSAGES)

    const reservation = resolveOutputReservation([
      makeModel({ maxOutputTokens: 8_000 }),
      makeModel({ maxOutputTokens: 64_000 })
    ])

    expect(reservation).toBe(64_000)
  })

  it('still reserves when only some of the compared models declare one', () => {
    mockResolveEndpoint
      .mockReturnValueOnce({ endpointType: ENDPOINT_TYPE.OPENAI_CHAT_COMPLETIONS })
      .mockReturnValueOnce({ endpointType: ENDPOINT_TYPE.ANTHROPIC_MESSAGES })

    expect(resolveOutputReservation([makeModel(), makeModel({ maxOutputTokens: 32_000 })])).toBe(32_000)
  })

  it('skips the reservation when a provider is missing', () => {
    mockGetProvider.mockImplementation(() => {
      throw new Error('no row')
    })

    expect(resolveOutputReservation([makeModel()])).toBeUndefined()
  })
})
