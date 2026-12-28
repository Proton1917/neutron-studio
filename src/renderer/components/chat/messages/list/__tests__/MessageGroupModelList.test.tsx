import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { expect, it, vi } from 'vitest'

import type * as Ui from '@cherrystudio/ui'

import { MessageListProvider } from '../../MessageListProvider'
import {
  DEFAULT_MESSAGE_LIST_CONFIG,
  defaultMessageRenderConfig,
  type MessageListItem,
  type MessageListState
} from '../../types'
import MessageGroupMenuBar from '../MessageGroupMenuBar'
import MessageGroupModelList from '../MessageGroupModelList'
import SiblingNavigator from '../SiblingNavigator'

vi.mock('@cherrystudio/ui', async (original) => original<typeof Ui>())

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) =>
      (
        ({
          'message.message.multi_model_style.fold.expand': 'Switch to expanded tabs',
          'message.message.multi_model_style.fold.compress': 'Switch to compact tabs'
        }) as Record<string, string>
      )[key] ?? key
  })
}))

vi.mock('@renderer/components/Avatar/ModelAvatar', () => ({
  default: () => <span data-testid="model-avatar" />
}))

const messages: MessageListItem[] = ['glm-5', 'gpt-5'].map((name) => ({
  id: name,
  role: 'assistant',
  topicId: 'topic-1',
  createdAt: '2026-01-01T00:00:00.000Z',
  status: 'success',
  model: { id: name, name, provider: 'p' }
}))

function FoldGroup() {
  const [renderConfig, updateRenderConfig] = useState(defaultMessageRenderConfig)
  return (
    <MessageListProvider
      value={{
        state: {
          ...DEFAULT_MESSAGE_LIST_CONFIG,
          topic: { id: 'topic-1' } as MessageListState['topic'],
          messageNavigation: '',
          messages,
          partsByMessageId: {},
          renderConfig
        },
        actions: {
          updateRenderConfig: (updates) => updateRenderConfig((config) => ({ ...config, ...updates }))
        },
        meta: { selectionLayer: false }
      }}>
      <MessageGroupMenuBar
        multiModelMessageStyle="fold"
        setMultiModelMessageStyle={() => {}}
        messages={messages}
        selectMessageId="glm-5"
        setSelectedMessage={() => {}}
      />
    </MessageListProvider>
  )
}

it('updates fold tab names when the display toggle changes the list configuration', async () => {
  const user = userEvent.setup()
  render(<FoldGroup />)
  expect(screen.getByText('gpt-5')).toBeVisible()

  await user.click(screen.getByRole('button', { name: 'Switch to compact tabs' }))
  expect(screen.queryByText('gpt-5')).not.toBeInTheDocument()
  expect(screen.getByText('glm-5')).toBeVisible()

  await user.click(screen.getByRole('button', { name: 'Switch to expanded tabs' }))
  expect(screen.getByText('gpt-5')).toBeVisible()
})

it('keeps compact replies identifiable on hover and selectable', async () => {
  const user = userEvent.setup()
  const setSelectedMessage = vi.fn()
  render(
    <MessageGroupModelList
      messages={messages}
      selectMessageId="glm-5"
      setSelectedMessage={setSelectedMessage}
      displayMode="compact"
    />
  )

  const selectedTab = screen.getByRole('radio', { name: 'glm-5' })
  expect(selectedTab).toHaveAttribute('aria-checked', 'true')

  const unselectedTab = screen.getAllByRole('radio')[1]
  expect(within(unselectedTab).queryByText('gpt-5')).not.toBeInTheDocument()
  await user.hover(within(unselectedTab).getByTestId('model-avatar'))
  expect(await screen.findByRole('tooltip')).toHaveTextContent('gpt-5')
  await user.click(unselectedTab)
  expect(setSelectedMessage).toHaveBeenCalledWith(messages[1])
})

it('keeps the selected answer in the visible strip when switching across clipped tabs', () => {
  const tabs = (id: string) => (
    <MessageGroupModelList
      messages={messages}
      selectMessageId={id}
      setSelectedMessage={() => {}}
      displayMode="expanded"
    />
  )
  const view = render(tabs('glm-5'))
  const viewport = screen.getByRole('radiogroup').parentElement!
  const choices = screen.getAllByRole('radio')
  Object.defineProperties(viewport, { scrollWidth: { value: 240 }, clientWidth: { value: 96 } })
  viewport.getBoundingClientRect = () => new DOMRect(0, 0, 96, 32)
  choices.forEach((item, index) => {
    item.getBoundingClientRect = () => new DOMRect(index * 120 - viewport.scrollLeft, 0, 86, 26)
  })
  view.rerender(tabs('gpt-5'))
  expect(choices[1].getBoundingClientRect().right).toBeLessThanOrEqual(96)
  view.rerender(tabs('glm-5'))
  expect(choices[0].getBoundingClientRect().left).toBeGreaterThanOrEqual(0)
})

it('switches same-model replies by their IDs and keeps the pager on the saved selection until confirmation', async () => {
  const user = userEvent.setup()
  const replies = ['first', 'second'].map((id) => ({ ...messages[0], id }))
  const setActiveBranch = vi.fn()
  const renderBranch = (activeIndex: number) => (
    <MessageListProvider
      value={{
        state: {
          ...DEFAULT_MESSAGE_LIST_CONFIG,
          topic: { id: 'topic-1' } as MessageListState['topic'],
          messageNavigation: '',
          messages: [replies[activeIndex]],
          renderConfig: defaultMessageRenderConfig,
          partsByMessageId: {},
          getMessageSiblings: () => ({ group: replies, activeIndex, regeneratedReplies: replies })
        },
        actions: { setActiveBranch },
        meta: { selectionLayer: false }
      }}>
      <SiblingNavigator messageId={replies[activeIndex].id} foldDisplayMode="expanded" />
    </MessageListProvider>
  )

  const view = render(renderBranch(1))
  const choices = screen.getAllByRole('radio', { name: 'glm-5' })
  expect(choices[1]).toBeChecked()
  await user.click(choices[0])
  expect(setActiveBranch).toHaveBeenCalledWith('first')
  expect(choices[1]).toBeChecked()
  expect(screen.getByText('2/2')).toBeVisible()
  view.rerender(renderBranch(0))
  expect(screen.getAllByRole('radio')[0]).toBeChecked()
  await user.click(screen.getByRole('button', { name: 'common.next' }))
  expect(setActiveBranch).toHaveBeenLastCalledWith('second')
})
