import type { FC } from 'react'
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  Button,
  EmptyState,
  RowFlex,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Spinner
} from '@cherrystudio/ui'
import { usePreference } from '@data/hooks/usePreference'
import { loggerService } from '@logger'
import {
  SettingDivider,
  SettingGroup,
  SettingRow,
  SettingRowTitle,
  SettingTitle
} from '@renderer/components/SettingsPrimitives'
import { ipcApi } from '@renderer/ipc'
import { toast } from '@renderer/services/toast'

const logger = loggerService.withContext('ObsidianSettings')

const ObsidianSettings: FC = () => {
  const { t, i18n } = useTranslation()

  const [defaultObsidianVault, setDefaultObsidianVault] = usePreference('data.integration.obsidian.default_vault')

  const [vaults, setVaults] = useState<Array<{ path: string; name: string }>>([])
  const [loading, setLoading] = useState<boolean>(false)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    const fetchVaults = async () => {
      try {
        setLoading(true)
        setError(null)
        const vaultsData = await ipcApi.request('export.obsidian.get_vaults')

        setVaults(vaultsData)
        if (vaultsData.length === 0) {
          setError(t('settings.data.obsidian.default_vault_no_vaults'))
          return
        }

        if (
          !defaultObsidianVault ||
          ('__TAURI_INTERNALS__' in window && !vaultsData.some((v) => v.name === defaultObsidianVault))
        ) {
          void setDefaultObsidianVault(vaultsData[0].name)
        }
      } catch (error) {
        logger.error('Failed to fetch Obsidian vaults', error as Error)
        setError(t('settings.data.obsidian.default_vault_fetch_error'))
      } finally {
        setLoading(false)
      }
    }

    void fetchVaults()
  }, [defaultObsidianVault, setDefaultObsidianVault, t])

  const authorize = async (remove: boolean) => {
    setLoading(true)
    try {
      const { invoke } = window.electron.ipcRenderer
      const chosen = remove
        ? await invoke('export:forget-vault', defaultObsidianVault)
        : await invoke('export:choose-vault')
      if (!remove && !chosen) return
      const allowed = await ipcApi.request('export.obsidian.get_vaults')
      setVaults(allowed)
      setError(null)
      await setDefaultObsidianVault(chosen?.name ?? allowed[0]?.name ?? '')
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error))
    } finally {
      setLoading(false)
    }
  }

  const handleChange = (value: string) => {
    void setDefaultObsidianVault(value)
  }

  return (
    <SettingGroup>
      <SettingTitle>{t('settings.data.obsidian.title')}</SettingTitle>
      <SettingDivider />
      <SettingRow id="setting-data-obsidian-default-vault" className="scroll-mt-6">
        <SettingRowTitle>{t('settings.data.obsidian.default_vault')}</SettingRowTitle>
        <RowFlex className="gap-1.25">
          {loading ? (
            <Spinner text={t('common.loading')} />
          ) : vaults.length > 0 ? (
            <Select value={defaultObsidianVault || undefined} onValueChange={handleChange}>
              <SelectTrigger className="w-75 max-w-full">
                <SelectValue placeholder={t('settings.data.obsidian.default_vault_placeholder')} />
              </SelectTrigger>
              <SelectContent>
                {vaults.map((vault) => (
                  <SelectItem key={vault.name} value={vault.name}>
                    {vault.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          ) : (
            <EmptyState compact description={error || t('settings.data.obsidian.default_vault_no_vaults')} />
          )}
          {'__TAURI_INTERNALS__' in window && (
            <>
              <Button variant="outline" disabled={loading} onClick={() => authorize(false)}>
                {t('common.browse')}
              </Button>
              {vaults.some((v) => v.name === defaultObsidianVault) && (
                <Button variant="ghost" disabled={loading} onClick={() => authorize(true)}>
                  {t('settings.data.obsidian.forget_vault', {
                    defaultValue: i18n.language.startsWith('zh') ? '移除授权' : 'Remove access'
                  })}
                </Button>
              )}
            </>
          )}
        </RowFlex>
      </SettingRow>
    </SettingGroup>
  )
}

export default ObsidianSettings
