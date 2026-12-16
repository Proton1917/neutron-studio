import * as z from 'zod'

import { defineRoute } from '../define'

export const pythonRequestSchemas = {
  'python.execute': defineRoute({
    input: z.strictObject({
      script: z.string(),
      context: z.record(z.string(), z.unknown()),
      timeout: z.number().positive().max(3_600_000)
    }),
    output: z.object({ text: z.string(), image: z.string().optional(), failed: z.boolean().optional() })
  })
}
