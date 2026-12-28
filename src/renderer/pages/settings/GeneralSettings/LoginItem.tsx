import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import useSWR from 'swr'

import { Button, Switch } from '@cherrystudio/ui'
import { SettingDescription, SettingRow, SettingRowTitle } from '@renderer/components/SettingsPrimitives'
import { toast } from '@renderer/services/toast'
import { formatErrorMessage } from '@renderer/utils/error'

import type { LoginAction, SystemOptions } from '../systemOptions'

export function LoginItem({ api }: { api: SystemOptions }) {
  const { t } = useTranslation()
  const [saving, setSaving] = useState(false)
  const { data, error, mutate, isValidating } = useSWR('macos.loginItem', () => api.login('status'), {
    revalidateOnFocus: true,
    focusThrottleInterval: 0,
    dedupingInterval: 0,
    shouldRetryOnError: false
  })
  const busy = saving || isValidating
  const update = async (action: LoginAction) => {
    setSaving(true)
    try {
      await mutate(api.login(action), { revalidate: false })
    } catch (cause) {
      toast.error(formatErrorMessage(cause))
      await mutate()
    } finally {
      setSaving(false)
    }
  }
  return (
    <>
      <SettingRow id="setting-general-launch-onboot" className="scroll-mt-6">
        <SettingRowTitle>{t('settings.launch.onboot')}</SettingRowTitle>
        <Switch
          aria-label={t('settings.launch.onboot')}
          checked={data === 'enabled'}
          disabled={busy || !!error || (data !== 'enabled' && data !== 'disabled')}
          onCheckedChange={(checked) => void update(checked ? 'enable' : 'disable')}
        />
      </SettingRow>
      {error ? (
        <SettingDescription role="alert">{formatErrorMessage(error)}</SettingDescription>
      ) : data && data !== 'enabled' && data !== 'disabled' ? (
        <SettingDescription role="status">{t(data, { ns: 'rsSystem' })}</SettingDescription>
      ) : null}
      {data === 'requiresApproval' && (
        <div className="mt-2 flex flex-wrap gap-2">
          <Button variant="outline" disabled={busy} onClick={() => void update('openSettings')}>
            {t('openSettings', { ns: 'rsSystem' })}
          </Button>
          <Button variant="ghost" disabled={busy} onClick={() => void update('disable')}>
            {t('unregister', { ns: 'rsSystem' })}
          </Button>
        </div>
      )}
    </>
  )
}
