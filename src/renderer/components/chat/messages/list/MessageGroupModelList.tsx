import type { FC } from 'react'
import { memo, useCallback, useLayoutEffect, useRef } from 'react'

import { RowFlex, SegmentedControl, Tooltip } from '@cherrystudio/ui'
import ModelAvatar from '@renderer/components/Avatar/ModelAvatar'

import type { MessageListItem } from '../types'
import { getMessageListItemModel, isMessageListItemProcessing } from '../utils/messageListItem'

interface MessageGroupModelListProps {
  messages: MessageListItem[]
  selectMessageId: string
  setSelectedMessage: (message: MessageListItem) => void
  displayMode: 'expanded' | 'compact'
}

const MessageGroupModelList: FC<MessageGroupModelListProps> = ({
  messages,
  selectMessageId,
  setSelectedMessage,
  displayMode
}) => {
  const isCompact = displayMode === 'compact'
  const viewport = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const row = viewport.current
    if (!row) return
    const revealSelection = () => {
      const selected = row.querySelector<HTMLElement>('[role=radio][aria-checked=true]')
      if (!selected || row.scrollWidth <= row.clientWidth) return
      const bounds = row.getBoundingClientRect()
      const button = selected.getBoundingClientRect()
      if (button.left < bounds.left || button.width > bounds.width) row.scrollLeft += button.left - bounds.left
      else if (button.right > bounds.right) row.scrollLeft += button.right - bounds.right
    }
    revealSelection()
    const observer = new ResizeObserver(revealSelection)
    observer.observe(row)
    return () => observer.disconnect()
  }, [selectMessageId, isCompact])
  const renderLabel = useCallback(
    (message: MessageListItem) => {
      const isProcessing = isMessageListItemProcessing(message)
      const isSelected = message.id === selectMessageId
      const model = getMessageListItemModel(message)
      const modelName = model?.name || model?.id
      const avatar = <ModelAvatar className={isProcessing ? 'animation-pulse' : ''} model={model} size={20} />
      const showName = !isCompact || isSelected

      return (
        <SegmentedLabel>
          {showName || !modelName ? (
            avatar
          ) : (
            <Tooltip content={modelName} delay={600}>
              {avatar}
            </Tooltip>
          )}
          {showName && <ModelName>{modelName}</ModelName>}
        </SegmentedLabel>
      )
    },
    [isCompact, selectMessageId]
  )

  return (
    <Container>
      <ModelsContainer ref={viewport}>
        <SegmentedControl
          className="[&_button]:h-6.5 [&_button]:gap-1 [&_button]:px-2"
          value={selectMessageId}
          onValueChange={(value) => {
            const message = messages.find((message) => message.id === value) as MessageListItem
            setSelectedMessage(message)
          }}
          options={messages.map((message) => ({
            label: renderLabel(message),
            value: message.id
          }))}
          size="sm"
        />
      </ModelsContainer>
    </Container>
  )
}

const Container = ({ className, ...props }: React.ComponentPropsWithoutRef<typeof RowFlex>) => (
  <RowFlex className={['ml-1 flex-1 items-center overflow-hidden', className].filter(Boolean).join(' ')} {...props} />
)

const ModelsContainer = ({ className, ...props }: React.ComponentPropsWithRef<'div'>) => {
  return (
    <div
      className={[
        '@container/model-tabs flex flex-1 flex-row items-center justify-start overflow-x-auto px-1 [-ms-overflow-style:none] [scrollbar-width:none] [&::-webkit-scrollbar]:hidden',
        className
      ]
        .filter(Boolean)
        .join(' ')}
      {...props}
    />
  )
}

const SegmentedLabel = ({ className, ...props }: React.ComponentPropsWithoutRef<'div'>) => (
  <div className={['flex items-center gap-[5px] py-0.5', className].filter(Boolean).join(' ')} {...props} />
)

const ModelName = ({ className, ...props }: React.ComponentPropsWithoutRef<'span'>) => (
  <span
    className={['font-medium text-xs @max-[8rem]/model-tabs:sr-only', className].filter(Boolean).join(' ')}
    {...props}
  />
)

export default memo(MessageGroupModelList)
