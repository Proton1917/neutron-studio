import { resolve } from 'node:path'

import { setupTestDatabase } from '@test-helpers/db'
import { expect, it } from 'vitest'

import { messageService } from '@data/services/MessageService'
import { topicService } from '@data/services/TopicService'
import { createFsReadToolEntry, executeFsRead } from '@main/ai/tools/adapters/aiSdk/builtin/FsReadTool'
import { canContinueReply } from '@shared/ai/chatProgress'

import { getProviderFinishError, isInterruptedGeneration } from '../../runtime/aiSdk/failureFacts'
import { wrapToolsWithExecutionHooks } from '../../runtime/aiSdk/loop/hookRunner'
import { chatCheckpoint, joinResumedText } from '../chatRecovery'

setupTestDatabase()

it('reopens a completed tool step after interruption and reuses the exact call without another read', async () => {
  const input = { path: resolve('README.md'), limit: 1 }
  const output = await executeFsRead(input, new Set([input.path]))
  expect(output.kind).toBe('text')
  const { id: topicId } = topicService.create({})
  const {
    placeholders: [assistant]
  } = messageService.createUserMessageWithPlaceholders({
    topicId,
    userMessage: {
      mode: 'create',
      dto: { role: 'user', status: 'success', data: { parts: [{ type: 'text', text: input.path }] } }
    },
    placeholders: [{ role: 'assistant', status: 'pending', data: { parts: [] } }]
  })
  const { name, tool } = createFsReadToolEntry()
  const toolCallId = crypto.randomUUID()
  messageService.saveChatCheckpoint(assistant.id, [
    { type: 'step-start' },
    { type: 'dynamic-tool', toolName: name, toolCallId, input, output, state: 'output-available' }
  ])
  messageService.markMessagesError([assistant.id])
  const saved = messageService.getById(assistant.id)
  expect(canContinueReply(saved.status, saved.data.parts!)).toBe(true)
  expect(canContinueReply('success', saved.data.parts!)).toBe(false)
  const checkpoint = chatCheckpoint(saved.data.parts!)!
  expect(checkpoint.toolRounds).toBe(1)
  const resumed = messageService.resetAssistantForRetry(assistant.id, checkpoint.parts)
  const tools = wrapToolsWithExecutionHooks(
    { [name]: tool },
    {},
    { id: resumed.id, role: 'assistant', parts: resumed.data.parts! }
  )!
  await expect(tools[name].execute!(input, { toolCallId, messages: [] })).resolves.toEqual(output)
})

it('distinguishes an OpenRouter EOF from an explicit completion or a user stop', () => {
  const eof = getProviderFinishError({ finishReason: 'other' }, 'openrouter')
  expect(isInterruptedGeneration(eof)).toBe(true)
  expect(getProviderFinishError({ finishReason: 'other', rawFinishReason: 'other' }, 'openrouter')).toBeUndefined()
  expect(isInterruptedGeneration(AbortSignal.abort().reason)).toBe(false)
})

it('keeps the public counting reply in a single Markdown block across a dropped connection', () => {
  const prefix = '101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115'
  const suffix =
    ', 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140'
  const checkpoint = chatCheckpoint([{ type: 'step-start' }, { type: 'text', text: prefix, state: 'streaming' }])!
  expect(checkpoint.continueText).toBe(true)
  expect(canContinueReply('paused', checkpoint.parts)).toBe(true)
  const joined = joinResumedText(
    {
      id: crypto.randomUUID(),
      role: 'assistant',
      parts: [...checkpoint.parts, { type: 'step-start' }, { type: 'text', text: suffix, state: 'done' }]
    },
    checkpoint.parts.length
  )
  expect(joined.parts.filter((part) => part.type === 'text').map((part) => part.text)).toEqual([
    Array.from({ length: 40 }, (_, i) => i + 101).join(', ')
  ])
  expect(canContinueReply('success', joined.parts)).toBe(false)
})
