import { GripVertical, MoreVertical } from 'lucide-react'
import type { MouseEvent, ReactNode } from 'react'
import { useTranslation } from 'react-i18next'

import type { SortableDragHandleProps } from '@cherrystudio/ui'
import { ProviderAvatar } from '@renderer/pages/settings/ProviderSettings/components/ProviderAvatar'
import { providerListClasses } from '@renderer/pages/settings/ProviderSettings/primitives/ProviderSettingsPrimitives'
import { cn } from '@renderer/utils/style'
import type { Provider } from '@shared/data/types/provider'

interface ProviderListItemProps {
  provider: Provider
  selected: boolean
  dragging: boolean
  dragHandleProps?: SortableDragHandleProps
  onClick: () => void
  onOpenMenu?: () => void
  renderMenuButton?: (button: ReactNode) => ReactNode
}

export default function ProviderListItem({
  provider,
  selected,
  dragging,
  dragHandleProps,
  onClick,
  onOpenMenu,
  renderMenuButton
}: ProviderListItemProps) {
  const { t } = useTranslation()
  const handleOpenMenu = (event: MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation()
    onOpenMenu?.()
  }
  const hasTrailingSlot = provider.isEnabled || onOpenMenu
  const menuButton = onOpenMenu ? (
    <button
      type="button"
      data-testid={`provider-list-menu-${provider.id}`}
      aria-label={`${t('common.more')} ${provider.name}`}
      data-no-dnd
      onClick={handleOpenMenu}
      className={providerListClasses.itemMoreActions}>
      <MoreVertical size={14} />
    </button>
  ) : null

  return (
    <div
      ref={dragHandleProps?.ref}
      role="group"
      aria-label={t('chat.input.toolbar.drag_handle', { name: provider.name })}
      data-selected={selected ? 'true' : 'false'}
      data-dragging={dragging ? 'true' : 'false'}
      className={cn(
        'mac-resource-row group/row cursor-pointer',
        providerListClasses.item,
        selected ? providerListClasses.itemSelected : providerListClasses.itemIdle,
        dragging && 'opacity-65'
      )}>
      <button
        type="button"
        data-testid={`provider-list-item-${provider.id}`}
        data-selected={selected ? 'true' : 'false'}
        aria-label={provider.name}
        aria-current={selected || undefined}
        onClick={onClick}
        className={cn(
          providerListClasses.itemMain,
          'h-full cursor-pointer text-left outline-none before:absolute before:inset-0'
        )}>
        <span
          aria-hidden
          data-testid={`provider-list-drag-handle-${provider.id}`}
          data-dragging={dragging ? 'true' : 'false'}
          className={providerListClasses.itemDragHandle}>
          <GripVertical size={16} />
        </span>
        <span className={providerListClasses.itemIdentity}>
          <ProviderAvatar
            provider={provider}
            size={26}
            className={providerListClasses.itemAvatar}
            displayContext="provider-list"
          />
          <span className={providerListClasses.itemLabel}>{provider.name}</span>
        </span>
      </button>
      {hasTrailingSlot && (
        <div
          className={cn(
            providerListClasses.itemTrailingSlot,
            provider.isEnabled
              ? providerListClasses.itemTrailingSlotIndicatorOnly
              : providerListClasses.itemTrailingSlotAction
          )}>
          {provider.isEnabled && <span aria-hidden className={providerListClasses.itemEnabledDot} />}
          {menuButton && (renderMenuButton ? renderMenuButton(menuButton) : menuButton)}
        </div>
      )}
    </div>
  )
}
