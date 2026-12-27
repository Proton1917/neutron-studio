import { useEffect } from 'react'

import { usePreference } from '@data/hooks/usePreference'
import { autoReadService } from '@renderer/services/voice'
import { rsUnavailable } from '@renderer/utils/rsAvailability'

export function useAutoReadPreferenceSync(): void {
  const [enabled] = usePreference('feature.voice.auto_read.enabled')
  useEffect(() => {
    void autoReadService.setEnabled(enabled && !rsUnavailable('voice'))
  }, [enabled])
}
