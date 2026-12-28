import { cn } from '@renderer/utils/style'

import './ModelSelector.css'

export function ModelPickerTriggerLabel({
  name,
  provider,
  className
}: {
  name: string
  provider?: string
  className?: string
}) {
  const suffix = provider && name.endsWith(` · ${provider}`) ? ` · ${provider}` : ''
  const showProvider = provider && name !== provider && !suffix
  return (
    <span
      className={cn('flex min-w-0 items-center gap-2', className)}
      title={showProvider ? `${name} | ${provider}` : name}>
      <span className="model-display-name min-w-0 truncate">
        {suffix ? name.slice(0, -suffix.length) : name}
        {suffix && <span className="text-muted-foreground font-normal">{suffix}</span>}
      </span>
      {showProvider && (
        <span className="model-picker-trigger-provider max-w-[38%] min-w-0 shrink-[4] truncate text-xs text-muted-foreground">
          {provider}
        </span>
      )}
    </span>
  )
}
