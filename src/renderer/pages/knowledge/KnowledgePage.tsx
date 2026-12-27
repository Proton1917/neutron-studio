import { useTranslation } from 'react-i18next'

import { EmptyState } from '@cherrystudio/ui'
import { rsUnavailable } from '@renderer/utils/rsAvailability'

import { KnowledgePageProvider, useKnowledgePage } from './KnowledgePageProvider'
import KnowledgePageDetailSection from './sections/KnowledgePageDetailSection'
import KnowledgePageDialogSection from './sections/KnowledgePageDialogSection'
import KnowledgePageEmptyStateSection from './sections/KnowledgePageEmptyStateSection'
import KnowledgePageNavigatorSection from './sections/KnowledgePageNavigatorSection'
import KnowledgePageShell from './sections/KnowledgePageShell'

const KnowledgePageContent = () => {
  const { t } = useTranslation()
  const { bases, filePreview, isLoading, selectedBase } = useKnowledgePage()

  // No knowledge bases yet → a dedicated full-screen empty page (no navigator) that
  // guides the user to create their first base. The create dialog still mounts via
  // KnowledgePageDialogSection below.
  if (!isLoading && bases.length === 0) {
    return <KnowledgePageEmptyStateSection />
  }

  return (
    <KnowledgePageShell>
      <div className={filePreview ? 'hidden' : 'contents'} hidden={Boolean(filePreview)}>
        <KnowledgePageNavigatorSection />
      </div>
      {selectedBase ? (
        <KnowledgePageDetailSection />
      ) : (
        <main
          data-ui="knowledge.content"
          className="flex min-h-0 min-w-0 flex-1 items-center justify-center px-6 text-sm text-muted-foreground">
          {t('common.loading')}
        </main>
      )}
    </KnowledgePageShell>
  )
}

interface KnowledgePageProps {
  baseId?: string
  onBaseIdChange: (baseId?: string) => void
}

const KnowledgePage = ({ baseId, onBaseIdChange }: KnowledgePageProps) => {
  const { t } = useTranslation()
  const unavailable = rsUnavailable('knowledge')
  if (unavailable) {
    return (
      <main data-ui="knowledge.view" className="flex min-h-0 min-w-0 flex-1 flex-col">
        <EmptyState illustration="book" title={t('title.knowledge')} description={unavailable} />
      </main>
    )
  }
  return (
    <KnowledgePageProvider baseId={baseId} onBaseIdChange={onBaseIdChange}>
      <KnowledgePageContent />
      <KnowledgePageDialogSection />
    </KnowledgePageProvider>
  )
}

export default KnowledgePage
