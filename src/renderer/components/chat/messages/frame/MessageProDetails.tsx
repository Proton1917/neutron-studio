import { ChevronRight, GitFork } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Accordion, AccordionContent, AccordionItem, AccordionTrigger, Button } from '@cherrystudio/ui'
import { usePreference } from '@data/hooks/usePreference'
import type { ProDetails } from '@shared/data/types/message'

import ChatMarkdown from '../markdown/ChatMarkdown'

const labels = {
  running: 'message.tools.status.running',
  waiting: 'message.tools.pending',
  done: 'common.completed',
  failed: 'message.tools.status.failed',
  stopped: 'error.stream_paused'
} as const

function Usage({ value }: { value: ProDetails['summaryUsage'] }) {
  const { t } = useTranslation()
  const { input, output, reasoning, cached, cost } = value
  if (!input && !output && !reasoning && !cached && cost == null) return t('chat.message.token_details.unavailable')
  return [
    t('chat.message.token_details.input') + ' ' + input,
    t('chat.message.token_details.output') + ' ' + output,
    ...(reasoning ? [t('chat.message.token_details.reasoning') + ' ' + reasoning] : []),
    ...(cached ? [t('chat.message.token_details.cache_read') + ' ' + cached] : []),
    ...(cost != null ? ['$' + cost] : [])
  ].join(' · ')
}

interface Props {
  messageId: string
  details: ProDetails
}

export default function MessageProDetails(props: Props) {
  const [enabled] = usePreference('app.developer_mode.pro_branch_view')
  return enabled ? <Branches {...props} /> : null
}

function Branches({ messageId, details }: Props) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const failed = details.routes.filter((route) => route.status === 'failed').length
  return (
    <div className="mb-2 max-w-full font-sans text-sm text-muted-foreground">
      <Button
        variant="ghost"
        size="sm"
        className="transition-colors"
        aria-expanded={open}
        onClick={() => setOpen(!open)}>
        <GitFork size={14} />
        {t('models.type.pro_harness')} · {t('chat.message.flow.branches')} {details.routes.length}
        {failed > 0 && (
          <span className="text-error">
            {t(labels.failed)} {failed}
          </span>
        )}
        <ChevronRight size={14} className={open ? 'rotate-90' : undefined} />
      </Button>
      {open && (
        <div className="ml-2 space-y-1 border-l border-border pl-3 text-xs tabular-nums">
          <Accordion type="multiple">
            {details.routes.map((route) => (
              <AccordionItem key={route.id} value={route.id} className="border-0 first:border-t-0">
                <AccordionTrigger className="py-2 font-normal text-muted-foreground hover:text-foreground">
                  <span className={route.status === 'failed' ? 'text-error' : undefined}>
                    {route.id} · {t('paintings.inference_steps')} {route.step} · {t(labels[route.status])}
                  </span>
                </AccordionTrigger>
                {/* The virtual list measures the full route once. Only the chevron animates. */}
                <AccordionContent
                  contentClassName="data-[state=open]:animate-none data-[state=closed]:animate-none"
                  className="space-y-1 pt-0 pb-2 text-foreground">
                  <div className="text-xs text-muted-foreground">
                    <Usage value={route.usage} />
                  </div>
                  {route.error && <div className="wrap-anywhere text-error">{route.error}</div>}
                  {route.answer && (
                    <ChatMarkdown
                      block={{ id: messageId + '-answer-' + route.id, content: route.answer, status: 'success' }}
                    />
                  )}
                  {route.evidence && (
                    <ChatMarkdown
                      className="text-muted-foreground"
                      block={{ id: messageId + '-evidence-' + route.id, content: route.evidence, status: 'success' }}
                    />
                  )}
                </AccordionContent>
              </AccordionItem>
            ))}
          </Accordion>
          <div>
            {t('message.tools.workflow.summary')}　<Usage value={details.summaryUsage} />
          </div>
          <div>
            {t('chat.message.reply')}　<Usage value={details.synthesisUsage} />
          </div>
        </div>
      )}
    </div>
  )
}
