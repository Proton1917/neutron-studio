import { CirclePlay, CircleStop } from 'lucide-react'
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'

import type { ActionTool } from '@renderer/components/ActionTools'
import { TOOL_SPECS, useToolManager } from '@renderer/components/ActionTools'
import LoadingIcon from '@renderer/components/icons/LoadingIcon'

interface UseRunToolProps {
  enabled: boolean
  isRunning: boolean
  onRun: () => void
  onStop?: () => void
  setTools: React.Dispatch<React.SetStateAction<ActionTool[]>>
}

export const useRunTool = ({ enabled, isRunning, onRun, onStop, setTools }: UseRunToolProps) => {
  const { t } = useTranslation()
  const { registerTool, removeTool } = useToolManager(setTools)

  useEffect(() => {
    if (!enabled) return

    const canStop = isRunning && onStop
    const Icon = canStop ? CircleStop : isRunning ? LoadingIcon : CirclePlay
    registerTool({
      ...TOOL_SPECS.run,
      icon: <Icon className="tool-icon" />,
      tooltip: canStop ? t('common.stop') : t('code_block.run'),
      onClick: isRunning ? onStop : onRun
    })

    return () => removeTool(TOOL_SPECS.run.id)
  }, [enabled, isRunning, onRun, onStop, registerTool, removeTool, t])
}
