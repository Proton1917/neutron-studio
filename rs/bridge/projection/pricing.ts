import { type AiUsageRecordEntry, AiUsagePricingSnapshotSchema } from '@shared/data/types/aiUsageRecord'
import type { MessageStats } from '@shared/data/types/message'
import type { Currency } from '@shared/data/types/model'
import { computeLanguageCost } from '@shared/utils/usagePricing'

import type { Message, Usage, UsagePricing } from '../../src/types'

type Price = Pick<AiUsageRecordEntry, 'cost' | 'costSource' | 'costCurrency' | 'costBreakdown' | 'pricingSnapshot'>

export function priceUsage({ input, output, cached, cacheWritten, cost }: Usage, pricing: UsagePricing): Price {
  const pricingSnapshot = pricing.snapshot
    ? (AiUsagePricingSnapshotSchema.safeParse(pricing.snapshot).data ?? null)
    : null
  if (pricing.reportedCurrency && cost != null && Number.isFinite(cost) && cost >= 0) {
    return {
      cost,
      costCurrency: pricing.reportedCurrency,
      costSource: 'provider',
      costBreakdown: null,
      pricingSnapshot
    }
  }
  const computed =
    pricingSnapshot && (input || output) && cached + (cacheWritten ?? 0) <= input
      ? computeLanguageCost(
          {
            inputTokens: input,
            outputTokens: output,
            inputTokenDetails: { cacheReadTokens: cached, cacheWriteTokens: cacheWritten }
          },
          pricingSnapshot
        )
      : undefined
  return {
    cost: computed?.cost ?? null,
    costCurrency: computed ? pricingSnapshot!.currency : null,
    costSource: computed ? 'computed' : null,
    costBreakdown: computed?.breakdown ?? null,
    pricingSnapshot
  }
}

export function messageCosts(rounds: readonly Usage[], main: UsagePricing, summaries: Message['summaryModels']) {
  type Bucket = NonNullable<MessageStats['costs']>[number]
  const totals = new Map<Currency, Bucket>()
  let unpricedRequestCount = 0
  rounds.forEach((usage, i) => {
    const pricing = summaries?.[i] ? summaries[i].usagePricing : main
    const { cost, costCurrency, costSource } = priceUsage(usage, pricing ?? { snapshot: null, reportedCurrency: 'USD' })
    if (cost == null || !costCurrency) {
      unpricedRequestCount++
      return
    }
    const bucket = totals.get(costCurrency) ?? {
      currency: costCurrency,
      amount: 0,
      providerReportedRequestCount: 0,
      computedRequestCount: 0
    }
    bucket.amount += cost
    if (costSource === 'computed') bucket.computedRequestCount++
    else bucket.providerReportedRequestCount++
    totals.set(costCurrency, bucket)
  })
  return { costs: [...totals.values()].sort((a, b) => a.currency.localeCompare(b.currency)), unpricedRequestCount }
}
