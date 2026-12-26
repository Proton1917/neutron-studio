import { resolve } from 'node:path'

import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [react()],
  server: {
    port: 1420,
    strictPort: true,
    fs: {
      allow: [
        '.',
        '../build',
        '../packages/ui/src/styles',
        '../src/renderer/assets',
        '../src/renderer/components/layout/GlassSelection.css',
        '../src/renderer/components/chat/messages/blocks/ThinkingEffect.css',
        '../src/renderer/utils/message/reasoningLines.ts',
        '../src/renderer/components/ModelSelector/ModelSelector.css',
        '../packages/ui/icons/models',
        '../packages/ui/icons/providers'
      ].map((path) => resolve(path))
    }
  },
  build: { target: 'safari17', reportCompressedSize: false }
})
