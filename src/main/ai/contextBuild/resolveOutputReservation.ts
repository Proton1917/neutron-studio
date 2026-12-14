import { loggerService } from '@logger'
import { providerService } from '@main/data/services/ProviderService'
import { ENDPOINT_TYPE, type EndpointType, type Model } from '@shared/data/types/model'
import { isDeepSeekModel } from '@shared/utils/model'

import { resolveEffectiveEndpoint } from '../provider/endpoint'

const logger = loggerService.withContext('ai:outputReservation')

/** 请求与上下文预算共用同一输出额度，显式调用参数优先。 */
export function resolveRequestedMaxOutputTokens(
  requestMaxOutputTokens: number | undefined,
  customMaxOutputTokens: unknown,
  model: Model,
  endpointType: EndpointType | undefined
): number | undefined {
  if (requestMaxOutputTokens !== undefined) return requestMaxOutputTokens
  if (typeof customMaxOutputTokens === 'number') return customMaxOutputTokens

  if (endpointType === ENDPOINT_TYPE.ANTHROPIC_MESSAGES || isDeepSeekModel(model)) return model.maxOutputTokens
  return undefined
}

/** 多模型对比使用各请求中最大的输出预留量。 */
export function resolveOutputReservation(models: readonly Model[]): number | undefined {
  let largest: number | undefined
  for (const model of models) {
    const reservation = resolveRequestedMaxOutputTokens(undefined, undefined, model, endpointTypeOf(model))
    if (reservation !== undefined && (largest === undefined || reservation > largest)) largest = reservation
  }
  return largest
}

function endpointTypeOf(model: Model): EndpointType | undefined {
  try {
    return resolveEffectiveEndpoint(providerService.getByProviderId(model.providerId), model).endpointType
  } catch (error) {
    logger.warn('could not resolve endpoint for output reservation', { modelId: model.id, error })
    return undefined
  }
}
