import { invoke } from '@tauri-apps/api/core'

import { sharedMessageToUIMessage } from '@renderer/utils/message/messageProjection'
import type { AiStreamOpenRequest, AiStreamOpenResponse } from '@shared/ai/transport'
import { isBlankUserTurn } from '@shared/data/types/uiParts'
import type { InputFor } from '@shared/ipc/types'
import { normalizeMaxMessages, resolveMaxMessages } from '@shared/utils/contextSettings'
import { buildFirstUserMessageTitle } from '@shared/utils/conversationTitle'

import type { Message as NativeMessage } from '../../src/types'
import type { Bridge } from '../contract'
import { releaseSentAttachments, resolveAttachments } from '../files'
import { getTopicContext, isTemporary } from '../library'
import { selectedTools } from '../mcp'
import { getMessage, messagesChanged } from '../messages'
import { resolveModels } from '../model'
import { getPreference } from '../preferences'
import { rootId, toUIMessage } from '../projection'
import { getModelConfig } from '../providers'
import { activeExecutions, activeMessages, receiveReservations, refreshProjection } from '../streams'
import { abortTranslation } from '../utility'
import { clientRoutes } from '../web'

interface Reservation {
  questionId: string
  answerIds: string[]
  rows: NativeMessage[]
}

async function context(topicId: string) {
  const { topic, assistant } = await getTopicContext(topicId)
  const maxMessages = normalizeMaxMessages(
    resolveMaxMessages(assistant?.settings.contextSettings, getPreference('chat.context_settings.max_messages'))
  )
  return { topic, assistant, maxMessages }
}

async function estimate({ topicId, anchorId, modelId, fillsAnchor }: InputFor<'ai.topic.estimate_context'>) {
  if (isTemporary(topicId) || anchorId === rootId(topicId)) return null
  const [{ maxMessages }, model] = await Promise.all([context(topicId), getModelConfig(modelId)])
  return invoke<number | null>('estimate_context', { topicId, anchorId, modelId: model.id, fillsAnchor, maxMessages })
}

async function acknowledge(
  bridge: Bridge,
  topicId: string,
  ids: string[],
  preserveActiveNode: boolean,
  injected = false
): Promise<AiStreamOpenResponse> {
  messagesChanged(bridge, topicId, ids, !preserveActiveNode || ids.length > 1)
  await refreshProjection(topicId)
  const rows = await Promise.all(ids.map((id) => getMessage(id)))
  return {
    mode: injected ? 'injected' : 'started',
    preserveActiveNode,
    reservedMessages: rows.map(sharedMessageToUIMessage),
    activeExecutions: activeExecutions(topicId).filter(
      (execution) => injected || (execution.anchorMessageId && ids.includes(execution.anchorMessageId))
    )
  }
}

async function open(bridge: Bridge, request: AiStreamOpenRequest): Promise<AiStreamOpenResponse> {
  const { topicId, parentAnchorId, retryMessageId, appendToLiveGroupMessageId } = request
  if (request.trigger === 'regenerate-message' && !parentAnchorId) throw new Error('找不到原始问题')
  if (retryMessageId) {
    // A continuation keeps its stored route even when today's model catalog has changed.
    const old = await getMessage(retryMessageId)
    if (
      old.topicId !== topicId ||
      old.role !== 'assistant' ||
      old.parentId !== parentAnchorId ||
      request.mentionedModelIds?.length !== 1 ||
      old.modelId !== request.mentionedModelIds[0]
    ) {
      throw new Error('原回答或模型已变化，请重新选择')
    }
    await invoke('resume', { messageId: retryMessageId })
    return acknowledge(bridge, topicId, [retryMessageId], true)
  }

  const { topic, assistant, maxMessages } = await context(topicId)
  const submit = request.trigger === 'submit-message'
  const forkSourceId = submit ? request.forkSourceId : undefined
  const anchor = parentAnchorId === rootId(topicId) ? undefined : parentAnchorId
  let reserved = submit && request.targetMode === 'reserved-branch'
  if (submit && request.targetMode === undefined && anchor) {
    const parent = await getMessage(anchor)
    reserved = isBlankUserTurn({ ...parent, parts: parent.data.parts })
  }
  if (reserved && !anchor) throw new Error('请选择待填写的分支')
  const live = activeMessages(topicId).length > 0
  const steer = live && submit
  if (steer && (reserved || forkSourceId)) throw new Error('请等当前回答完成后再发送新分支')
  if (live && !submit && !appendToLiveGroupMessageId) throw new Error('当前话题仍在生成，请稍后重试')

  const mentioned = request.mentionedModelIds
  if (mentioned && new Set(mentioned).size !== mentioned.length) throw new Error('同一个模型不能重复选择')
  const { models, pro, proSummaryModel } = await resolveModels(
    {
      assistantId: topic.assistantId,
      topicModelId: topic.modelId,
      mentionedModelIds: steer ? mentioned?.slice(0, 1) : mentioned,
      proModeModelId: mentioned && mentioned.length > 1 ? undefined : request.proModeModelId,
      reasoningEffort: request.reasoningEffort,
      serviceTier: request.serviceTier,
      fastMode: request.fastMode,
      webSearch: assistant?.settings.enableWebSearch
        ? {
            client: await clientRoutes(),
            maxResults: getPreference('chat.web_search.max_results'),
            excludeDomains: getPreference('chat.web_search.exclude_domains'),
            modelToolsPreferred: getPreference('chat.web_search.model_tools_preferred')
          }
        : undefined
    },
    assistant
  )
  const parts = request.userMessageParts ?? []
  const text = parts.flatMap((part) => (part.type === 'text' ? [part.text] : [])).join('\n\n')
  const attachments = submit ? await resolveAttachments(parts, models) : []
  const toolNames = assistant && !pro && models.some((m) => m.tools) ? await selectedTools(assistant.id, assistant) : []
  const result = await invoke<Reservation>('chat_send', {
    input: {
      topicId,
      models,
      pro,
      ...(pro && { proSummaryModel }),
      text,
      initialTitle:
        submit && !forkSourceId && !anchor && !steer && !isTemporary(topicId) && !topic.isNameManuallyEdited
          ? buildFirstUserMessageTitle(text)
          : undefined,
      attachments,
      toolNames,
      maxMessages,
      system: assistant?.prompt ?? '',
      parentAnchorId: submit ? anchor : undefined,
      forkSourceId,
      questionId: submit ? undefined : anchor,
      appendToLiveGroupMessageId: live ? appendToLiveGroupMessageId : undefined,
      reserved,
      steer
    }
  })
  if (attachments.length) releaseSentAttachments(parts)
  const ids = [result.questionId, ...result.answerIds]
  const preserveActiveNode = live && Boolean(appendToLiveGroupMessageId)
  receiveReservations(topicId, result.rows, assistant)
  messagesChanged(bridge, topicId, forkSourceId ? [forkSourceId, ...ids] : ids, true)
  return {
    mode: result.answerIds.length === 0 ? 'injected' : 'started',
    preserveActiveNode,
    reservedMessages: result.rows.map((row) => toUIMessage(row, { assistant })),
    activeExecutions: activeExecutions(topicId).filter(
      (execution) =>
        !result.answerIds.length || (execution.anchorMessageId && result.answerIds.includes(execution.anchorMessageId))
    )
  }
}

async function abort({ topicId, messageId }: InputFor<'ai.stream.abort'>) {
  if (topicId.startsWith('translate:')) return abortTranslation(topicId)
  const live = activeMessages(topicId).filter((message) => !messageId || message.id === messageId)
  await Promise.all(live.map((message) => invoke('stop', { messageId: message.id })))
  if (live.length) await refreshProjection(topicId)
}

export function install(bridge: Bridge) {
  // Serialize admission on one topic only. A stop issued during reservation waits for the new IDs.
  const admissions = new Map<string, Promise<void>>()
  function dispatch<T>(topicId: string, action: () => Promise<T>) {
    const next = (admissions.get(topicId) ?? Promise.resolve()).then(action)
    const release = () => {
      if (admissions.get(topicId) === tail) admissions.delete(topicId)
    }
    const tail = next.then(release, release)
    admissions.set(topicId, tail)
    return next
  }
  bridge.rpc('ai.stream.open', (req: AiStreamOpenRequest) => dispatch(req.topicId, () => open(bridge, req)))
  bridge.rpc('ai.stream.abort', (req: InputFor<'ai.stream.abort'>) => dispatch(req.topicId, () => abort(req)))
  bridge.rpc('ai.topic.estimate_context', estimate)
}
