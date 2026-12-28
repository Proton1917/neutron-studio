import '@testing-library/jest-dom/vitest'
import { mockUsePreference } from '@test-mocks/renderer/usePreference'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

import i18n from '@renderer/i18n/resolver'
import { toast } from '@renderer/services/toast'

import MarkdownExportSettings from '../MarkdownExportSettings'
import ObsidianSettings from '../ObsidianSettings'

vi.mock('@cherrystudio/ui', async (importOriginal) => await importOriginal())

const { request } = vi.hoisted(() => ({ request: vi.fn() }))
vi.mock('@renderer/ipc', () => ({ ipcApi: { request } }))

const invoke = vi.fn()
const persist = vi.fn()
beforeEach(() => {
  vi.clearAllMocks()
  vi.stubGlobal('__TAURI_INTERNALS__', {})
  vi.stubGlobal('electron', { ipcRenderer: { invoke } })
})
afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('keeps the Markdown destination after cancellation or an error, and explicitly revokes it on clear', async () => {
  mockUsePreference.mockImplementation((key) => [key === 'data.export.markdown.path' ? '/old' : false, persist])
  invoke.mockResolvedValueOnce(null).mockRejectedValueOnce('不可使用此目录').mockResolvedValueOnce('/new')
  const user = userEvent.setup()
  render(<MarkdownExportSettings />)
  const choose = screen.getByRole('button', { name: i18n.t('settings.data.markdown_export.select') })
  expect(invoke).not.toHaveBeenCalled()
  await user.click(choose)
  await user.click(choose)
  expect(invoke).toHaveBeenCalledWith('export:choose-markdown')
  expect(toast.error).toHaveBeenCalledWith('不可使用此目录')
  expect(persist).not.toHaveBeenCalled()
  await user.click(choose)
  expect(persist).toHaveBeenCalledWith('/new')
  await user.click(screen.getByRole('button', { name: i18n.t('common.clear') }))
  expect(invoke).toHaveBeenLastCalledWith('export:forget-markdown')
  expect(persist).toHaveBeenLastCalledWith(null)
})

it('lists the saved Obsidian vault without prompting and refreshes the selection after removal and addition', async () => {
  const notes = { name: 'Notes', path: '/selected/Notes' }
  let saved = notes.name
  persist.mockImplementation(async (name: string) => {
    saved = name
  })
  mockUsePreference.mockImplementation(() => [saved, persist])
  request.mockResolvedValue([notes])
  const user = userEvent.setup()
  render(<ObsidianSettings />)
  expect(await screen.findByRole('combobox')).toHaveTextContent('Notes')
  expect(request).toHaveBeenCalledWith('export.obsidian.get_vaults')
  expect(invoke).not.toHaveBeenCalled()
  request.mockResolvedValue([])
  await user.click(screen.getByRole('button', { name: /移除授权|Remove access/ }))
  expect(invoke).toHaveBeenCalledWith('export:forget-vault', 'Notes')
  await waitFor(() => expect(persist).toHaveBeenCalledWith(''))
  expect(screen.queryByRole('combobox')).toBeNull()
  request.mockResolvedValue([notes])
  invoke.mockResolvedValueOnce(notes)
  await user.click(screen.getByRole('button', { name: i18n.t('common.browse') }))
  expect(invoke).toHaveBeenLastCalledWith('export:choose-vault')
  expect(persist).toHaveBeenLastCalledWith('Notes')
  expect(await screen.findByRole('combobox')).toHaveTextContent('Notes')
})
