import { useTranslation } from 'react-i18next'

import { MISSING_ATTACHMENT_NOTICE } from './messagePartPresentation'

export function ImportedStatusBlock({ status }: { status: string }) {
  const { t } = useTranslation()
  if (status.startsWith(MISSING_ATTACHMENT_NOTICE)) {
    return (
      <p className="rounded-md bg-warning-subtle px-2 py-1 text-sm break-words text-warning-subtle-foreground">
        {status}
      </p>
    )
  }
  return <p className="text-sm text-muted-foreground">{t('agent.import.source_status', { status })}</p>
}
