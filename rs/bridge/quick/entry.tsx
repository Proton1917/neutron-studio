import '@renderer/assets/styles/index.css'
import '@renderer/assets/styles/tailwind.css'
import { createRoot } from 'react-dom/client'

import { prepareWindow } from '@renderer/windows/prepareWindow'
import QuickAssistantApp from '@renderer/windows/quickAssistant/QuickAssistantApp'

import { QuickPanel } from './panel'

await prepareWindow({ preference: 'all' })
document.getElementById('spinner')?.remove()
createRoot(document.getElementById('root')!).render(
  <QuickAssistantApp>
    <QuickPanel />
  </QuickAssistantApp>
)
