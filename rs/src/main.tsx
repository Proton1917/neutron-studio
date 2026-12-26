import { createRoot } from 'react-dom/client'

import { App } from './App'
import { attachPython } from './python/Python'

const python = attachPython().then(
  () => '',
  (error: unknown) => 'Python 沙盒连接失败。' + String(error)
)
createRoot(document.getElementById('root')!).render(<App python={python} />)
