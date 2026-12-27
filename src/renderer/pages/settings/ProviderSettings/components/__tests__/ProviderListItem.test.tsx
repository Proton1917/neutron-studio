// @vitest-environment jsdom
import { installDndDomStubs } from '@test-mocks/dndDomStubs'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { beforeAll, describe, expect, it, vi } from 'vitest'

import { CommandContextKeyProvider, CommandProvider } from '@renderer/components/command'
import i18n from '@renderer/i18n/resolver'
import type { Provider } from '@shared/data/types/provider'

import ProviderListContent from '../../ProviderList/ProviderListContent'
import ProviderListItemWithContextMenu from '../../ProviderList/ProviderListItemWithContextMenu'

vi.unmock('@cherrystudio/ui')
vi.mock('../ProviderAvatar', () => ({ ProviderAvatar: () => null }))
vi.mock('../../ModelNotesPopup', () => ({ default: { show: vi.fn() } }))

const single = { id: 'openrouter', name: 'OpenRouter', isEnabled: true, presetProviderId: 'openrouter' } as Provider
const copy = { ...single, id: 'alternate', name: 'Alternate' }

function ProviderList({ providers = [single] }: { providers?: Provider[] }) {
  const [selected, setSelected] = useState('')
  const [menu, setMenu] = useState('')
  return (
    <CommandContextKeyProvider>
      <CommandProvider>
        <ProviderListContent
          providers={providers}
          visibleProviders={providers}
          searchActive={false}
          expandedGroups={{ openrouter: true }}
          onToggleGroup={() => {}}
          onDragStateChange={() => {}}
          onReorder={() => {}}
          renderItem={(provider, _, state) => (
            <ProviderListItemWithContextMenu
              provider={provider}
              selected={selected === provider.id}
              listState={state}
              onSelect={() => setSelected(provider.id)}
              contextOpen={menu === provider.id}
              onContextOpenChange={(open) => setMenu(open ? provider.id : '')}
              onEdit={() => {}}
              onDelete={() => {}}
              onSetListItemRef={() => {}}
              showManagementActions={false}
            />
          )}
        />
      </CommandProvider>
    </CommandContextKeyProvider>
  )
}

describe('ProviderListItem', () => {
  beforeAll(installDndDomStubs)
  beforeAll(async () => {
    await i18n.changeLanguage('en-US')
  })

  it.each([
    { providers: [single], name: 'OpenRouter' },
    { providers: [single, copy], name: 'Alternate' }
  ])('exposes separate selection and menu buttons for the sortable $name row', async ({ providers, name }) => {
    const user = userEvent.setup()
    render(<ProviderList providers={providers} />)

    const group = screen.getByRole('group', { name: `Drag to reorder ${name}` })
    await waitFor(() => expect(group).toHaveAttribute('tabindex', '0'))
    // WebKit collapses every descendant of a pressed-state button into one checkbox.
    expect(screen.queryByRole('button', { pressed: false })).not.toBeInTheDocument()
    const row = within(group).getByRole('button', { name })
    await user.click(within(group).getByRole('button', { name: `More ${name}` }))
    expect(await screen.findByRole('menuitem', { name: 'Model Notes' })).toBeVisible()
    await user.keyboard('{Escape}')
    expect(row).not.toHaveAttribute('aria-current')
    await user.click(row)
    expect(row).toHaveAttribute('aria-current', 'true')
  })

  it('can pick up the row with Space and cancel with Escape without selecting it', async () => {
    const user = userEvent.setup()
    render(<ProviderList />)
    const group = screen.getByRole('group', { name: 'Drag to reorder OpenRouter' })
    await waitFor(() => expect(group).toHaveAttribute('tabindex', '0'))
    group.focus()
    await user.keyboard(' ')
    await waitFor(() => expect(group).toHaveAttribute('aria-grabbed', 'true'))
    await user.keyboard('{Escape}')
    await waitFor(() => expect(group).toHaveAttribute('aria-grabbed', 'false'))
    expect(within(group).getByRole('button', { name: 'OpenRouter' })).not.toHaveAttribute('aria-current')
  })

  it.each(['{Enter}', ' '])('selects with %j without starting a drag', async (key) => {
    const user = userEvent.setup()
    render(<ProviderList />)
    const row = screen.getByRole('button', { name: 'OpenRouter' })
    row.focus()
    await user.keyboard(key)
    expect(row).toHaveAttribute('aria-current', 'true')
    expect(screen.queryByRole('menu')).not.toBeInTheDocument()
  })
})
