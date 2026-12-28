import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { toast } from '@renderer/services/toast'
import type { ApiKeyEntry } from '@shared/data/types/provider'

import { useCopyToClipboard } from '../hooks/useCopyToClipboard'

interface Credentials {
  key(providerId: string, id: string): Promise<string>
  headers(providerId: string, reveal: boolean): Promise<Record<string, string>>
}

export function providerCredentials() {
  return (window.api as { rsProviderCredentials?: Credentials } | undefined)?.rsProviderCredentials
}

export function useProviderCredential(providerId: string, entry?: ApiKeyEntry) {
  const { t } = useTranslation()
  const [copied, copy] = useCopyToClipboard()
  const [visible, setVisible] = useState<{ providerId: string; entry: ApiKeyEntry; value: string }>()
  const revealed = visible?.providerId === providerId && visible.entry === entry ? visible.value : undefined
  const revision = useRef<symbol | null>(null)
  const keychainOnly = entry && 'keychainOnly' in entry && entry.keychainOnly === true
  useEffect(() => {
    setVisible(undefined)
    return () => {
      revision.current = null
    }
  }, [providerId, entry])

  async function access(action: 'copy' | 'show') {
    if (!entry) return
    const current = (revision.current = Symbol())
    if (action === 'show' && revealed !== undefined) {
      setVisible(undefined)
      return
    }
    try {
      const value = keychainOnly ? await providerCredentials()?.key(providerId, entry.id) : entry.key
      if (current !== revision.current) return
      if (!value) throw new Error(t('error.no_api_key'))
      if (action === 'copy') await copy(value)
      else setVisible({ providerId, entry, value })
    } catch (error) {
      if (current === revision.current) toast.error(error instanceof Error ? error.message : String(error))
    }
  }
  return { keychainOnly, copied, revealed, copy: () => access('copy'), toggle: () => access('show') }
}
