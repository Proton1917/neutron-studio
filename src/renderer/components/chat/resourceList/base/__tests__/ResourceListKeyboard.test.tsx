import type * as ReactVirtual from '@tanstack/react-virtual'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type * as Platform from '@renderer/utils/platform'

import { ResourceListActionContextMenu } from '../../../actions/ResourceListActionContextMenu'
import { ResourceList } from '../ResourceList'

vi.unmock('@cherrystudio/ui')
vi.mock('@renderer/utils/platform', async (original) => ({
  ...(await original<typeof Platform>()),
  isMac: true
}))
vi.mock('@tanstack/react-virtual', async (original) => ({
  ...(await original<typeof ReactVirtual>()),
  useVirtualizer: ({ count }: { count: number }) => ({
    getTotalSize: () => count * 36,
    getVirtualItems: () =>
      Array.from({ length: count }, (_, index) => ({ index, key: index, start: index * 36, size: 36 })),
    measure: vi.fn(),
    measureElement: vi.fn(),
    scrollToIndex: vi.fn()
  })
}))

const api = window.api
afterEach(() => {
  window.api = api
})

function setup(variant: 'assistant' | 'topic') {
  const user = userEvent.setup()
  const items = [
    { id: 'a', name: 'Alpha' },
    { id: 'b', name: 'Beta' }
  ]
  const edit = vi.fn()
  const rename = vi.fn()
  const popup = vi.fn().mockResolvedValue(null)
  window.api = { ...api, command: { ...api.command, showNativePopupMenu: popup } }
  const Provider = ResourceList.Provider
  render(
    <Provider variant={variant} items={items} selectedId="a" onRenameItem={rename}>
      <ResourceList.Frame onEditItem={variant === 'assistant' ? edit : undefined}>
        <ResourceList.Body
          renderItem={(item) => (
            <ResourceListActionContextMenu
              item={item}
              actions={[
                {
                  id: 'edit',
                  label: item.name,
                  danger: false,
                  availability: { visible: true, enabled: true },
                  children: []
                }
              ]}
              onAction={() => {}}>
              <ResourceList.Item item={item}>
                <ResourceList.ItemTitle>{item.name}</ResourceList.ItemTitle>
                <ResourceList.RenameField item={item} aria-label={`Rename ${item.name}`} autoFocus />
                <button type="button">More</button>
              </ResourceList.Item>
            </ResourceListActionContextMenu>
          )}
        />
      </ResourceList.Frame>
    </Provider>
  )
  const list = screen.getByRole('listbox')
  list.focus()
  return { user, list, edit, rename, popup }
}

describe('Resource list keyboard actions', () => {
  it('routes the native rename command to the focused topic and leaves changes uncommitted', async () => {
    const { user, rename } = setup('topic')
    const row = screen.getByRole('option', { name: /Beta/ })
    row.focus()
    fireEvent(row, new CustomEvent('neutron:menu-command', { bubbles: true, detail: 'topic.rename' }))
    expect(screen.getByRole('textbox', { name: 'Rename Beta' })).toHaveFocus()
    await user.keyboard('{Escape}')
    expect(rename).not.toHaveBeenCalled()
  })

  it('renames the active topic without switching the selected conversation', async () => {
    const { user, rename, list } = setup('topic')
    await user.keyboard('{ArrowDown}{F2}')
    const input = screen.getByRole('textbox', { name: 'Rename Beta' })
    await user.clear(input)
    await user.type(input, 'Edited{Enter}')
    expect(list).toHaveFocus()
    expect(rename).toHaveBeenCalledExactlyOnceWith('b', 'Edited')
    expect(screen.getByRole('option', { selected: true })).toHaveTextContent('Alpha')
  })

  it('returns to the same topic after cancelling a row edit', async () => {
    const { user, list, rename } = setup('topic')
    screen.getByRole('option', { name: /Beta/ }).focus()
    await user.keyboard('{F2}draft{Escape}')
    expect(list).toHaveFocus()
    expect(rename).not.toHaveBeenCalled()
    await user.keyboard('{F2}')
    expect(screen.getByRole('textbox', { name: 'Rename Beta' })).toHaveValue('Beta')
  })

  it('targets the focused assistant even when the listbox cursor is elsewhere', async () => {
    const { user, edit } = setup('assistant')
    screen.getByRole('option', { name: /Beta/ }).focus()
    await user.keyboard('{F2}')
    expect(edit).toHaveBeenCalledExactlyOnceWith('b')
  })

  it.each(['assistant', 'topic'] as const)('opens the %s row menu once at the active item', async (variant) => {
    const { user, popup } = setup(variant)
    await user.keyboard('{ArrowDown}{Shift>}{F10}{/Shift}')
    await waitFor(() => expect(popup).toHaveBeenCalledOnce())
    expect(popup.mock.calls[0][0].items).toContainEqual(expect.objectContaining({ label: 'Beta' }))
  })

  it('leaves composition, consumed events, modifiers and child controls alone', async () => {
    const { user, edit, list, popup } = setup('assistant')
    fireEvent.keyDown(list, { key: 'F2', isComposing: true })
    fireEvent.keyDown(list, { key: 'F10', shiftKey: true, keyCode: 229 })
    list.addEventListener('keydown', (event) => event.preventDefault(), { once: true })
    await user.keyboard('{F2}{Control>}{F2}{/Control}{F10}')
    screen.getAllByRole('button', { name: 'More' })[0].focus()
    await user.keyboard('{F2}{Shift>}{F10}{/Shift}')
    fireEvent.keyDown(list, { key: 'F2' })
    expect(edit).not.toHaveBeenCalled()
    expect(popup).not.toHaveBeenCalled()
  })
})
