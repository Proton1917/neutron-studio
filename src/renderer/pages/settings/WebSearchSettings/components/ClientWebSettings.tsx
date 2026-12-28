import { useTranslation } from 'react-i18next'

import { Switch } from '@cherrystudio/ui'
import { SettingDivider, SettingRow, SettingRowTitle, SettingSubtitle } from '@renderer/components/SettingsPrimitives'
import { useClientWeb } from '@renderer/hooks/useClientWeb'
import { useWebSearchProviders } from '@renderer/hooks/useWebSearch'
import { isWebSearchProviderReady } from '@shared/utils/webSearch'

import { useWebSearchPersist } from '../hooks/useWebSearchPersist'

export function ClientWebSettings() {
  const { t, i18n } = useTranslation()
  const { defaultSearchKeywordsProvider: search, defaultFetchUrlsProvider: fetch } = useWebSearchProviders()
  const access = useClientWeb(search, fetch)
  const save = useWebSearchPersist()
  const zh = i18n.language?.startsWith('zh') ?? true
  const text = (name: string, chinese: string, english: string) =>
    t('settings.tool.websearch.' + name, { defaultValue: zh ? chinese : english })
  const rows = [
    {
      feature: 'searchKeywords',
      provider: search,
      permission: access.search,
      backup: search?.id === 'exa-mcp' ? '' : 'Exa MCP'
    },
    {
      feature: 'fetchUrls',
      provider: fetch,
      permission: access.fetch,
      backup: fetch?.id === 'fetch' ? 'Jina' : text('direct_fetch', '直接读取网页', 'Direct fetch')
    }
  ] as const
  return (
    <>
      <SettingDivider />
      <SettingSubtitle>
        {t('settings.tool.websearch.rs_permission', {
          defaultValue: zh
            ? '开启对话中的网络搜索后，允许模型自动发送关键词或网址，并将结果发回模型。服务可能收费。'
            : 'When web search is on, the model can send queries or URLs to the enabled services and receive their results. Provider fees may apply.'
        })}
      </SettingSubtitle>
      {rows.map(({ feature, provider, permission, backup }) => {
        if (!provider) return null
        const direct = provider.id === 'fetch'
        const title =
          feature === 'searchKeywords'
            ? text('allow_search', '允许搜索', 'Allow search')
            : text('allow_fetch', '允许抓取网页', 'Allow web fetch')
        const label = direct
          ? text('allow_direct_fetch', '直接访问公开网页', 'Allow direct access to public pages')
          : title + ' · ' + provider.name
        const fallbackLabel = text('use_fallback', '失败时改用', 'On failure, use') + ' ' + backup
        return (
          <div key={feature}>
            <SettingRow>
              <SettingRowTitle>{label}</SettingRowTitle>
              <Switch
                aria-label={label}
                checked={permission.enabled}
                disabled={access.saving || (!permission.enabled && !isWebSearchProviderReady(provider, feature))}
                onCheckedChange={(checked) =>
                  void save(() => permission.set(checked, false), 'Failed to save web service permission')
                }
              />
            </SettingRow>
            {permission.enabled && backup && (
              <SettingRow>
                <SettingRowTitle>{fallbackLabel}</SettingRowTitle>
                <Switch
                  aria-label={fallbackLabel}
                  checked={permission.fallback}
                  disabled={access.saving}
                  onCheckedChange={(checked) =>
                    void save(() => permission.set(true, checked), 'Failed to save web fallback permission')
                  }
                />
              </SettingRow>
            )}
          </div>
        )
      })}
    </>
  )
}
