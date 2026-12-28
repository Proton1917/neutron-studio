import { useEffect, useState } from 'react'

import type { WebSearchProvider } from '@shared/data/preference/preferenceTypes'

type Feature = 'searchKeywords' | 'fetchUrls'
type Service = Pick<WebSearchProvider, 'id'> & { host: string }
type Permissions = Partial<Record<Feature, Service & { fallback?: Service }>>
interface ClientWeb {
  grants(): Promise<Permissions>
  allow(feature: Feature, target: Service, enabled: boolean, fallback: boolean): Promise<Permissions>
}

export function useClientWeb(search?: WebSearchProvider, fetch?: WebSearchProvider) {
  const api = (window.api as typeof window.api & { rsWeb?: ClientWeb })?.rsWeb
  const [grants, setGrants] = useState<Permissions>({})
  const [saving, setSaving] = useState(false)
  useEffect(() => {
    if (!api) return
    let active = true
    const reload = () => {
      void api.grants().then(
        (value) => {
          if (active) setGrants(value)
        },
        () => {
          if (active) setGrants({})
        }
      )
    }
    reload()
    window.addEventListener('neutron-web-changed', reload)
    return () => {
      active = false
      window.removeEventListener('neutron-web-changed', reload)
    }
  }, [api, search, fetch])

  function permission(feature: Feature, provider?: WebSearchProvider) {
    const host = provider?.capabilities.find((c) => c.feature === feature)?.apiHost ?? ''
    const granted = grants[feature]
    const enabled = Boolean(granted && granted.id === provider?.id && granted.host === host)
    return {
      enabled,
      fallback: enabled && Boolean(granted?.fallback),
      async set(enable: boolean, fallback: boolean) {
        if (!provider || !api) return
        setSaving(true)
        try {
          setGrants(await api.allow(feature, { id: provider.id, host }, enable, fallback))
          window.dispatchEvent(new Event('neutron-web-changed'))
        } finally {
          setSaving(false)
        }
      }
    }
  }

  return {
    native: Boolean(api),
    saving,
    search: permission('searchKeywords', search),
    fetch: permission('fetchUrls', fetch)
  }
}
