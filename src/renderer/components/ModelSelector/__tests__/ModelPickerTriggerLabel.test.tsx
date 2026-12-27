import { render, screen } from '@testing-library/react'
import { expect, it } from 'vitest'

import { ModelPickerTriggerLabel } from '../ModelPickerTriggerLabel'

it.each(['DeepSeek Flash 1214 · OpenRouter', 'GPT-6.3 Astra · OpenRouter', 'OpenRouter'])(
  'shows the provider once in the label and tooltip for %s',
  (name) => {
    render(<ModelPickerTriggerLabel name={name} provider="OpenRouter" />)
    expect(screen.getByTitle(name).textContent).toBe(name)
  }
)

it.each(['GPT-6.3 Astra', 'OpenRouter · preview', 'GPT-6.3 Astra · OpenRouter Pro'])(
  'keeps the separate provider when %s has no matching suffix',
  (name) => {
    render(<ModelPickerTriggerLabel name={name} provider="OpenRouter" />)
    expect(screen.getByTitle(`${name} | OpenRouter`).textContent).toBe(name + 'OpenRouter')
  }
)
