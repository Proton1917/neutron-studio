import { deepStrictEqual } from 'node:assert'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'

import tailwindcss from '@tailwindcss/vite'
import { tanstackRouter } from '@tanstack/router-plugin/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

import web from './config/tsconfig.web.json'
import { bundledCatalog } from './packages/provider-registry/src/bundled-catalog'
import { uiContractPlugin } from './scripts/ui-contract/vitePlugin'

const here = (path: string) => resolve(import.meta.dirname, path)
const source = (file: string) => readFileSync(here('src/renderer/' + file), 'utf8')
const aliases = Object.entries(web.compilerOptions.paths)
  .filter(([key]) => !key.startsWith('@test-'))
  .map(([key, [file]]) => ({
    find: key.replace(/\/\*$/, ''),
    replacement: here('config/' + file.replace(/\/\*$/, '').replace(/\/index\.ts$/, ''))
  }))
  .sort((a, b) => b.find.length - a.find.length)

export default defineConfig({
  root: here('rs'),
  publicDir: here('rs/public'),
  cacheDir: here('node_modules/.cache/vite-rs'),
  envDir: false,
  define: { __APP_EDITION__: JSON.stringify('global') },
  plugins: [
    {
      name: 'neutron-bundled-catalog',
      apply: 'build',
      transform(_, id) {
        if (id !== here('packages/provider-registry/src/bundled-catalog.ts')) return null
        // The imported catalog validates all three bundled JSON files with their original schemas.
        // Only ship the validated snapshot if serialization preserves every value.
        const json = JSON.stringify(bundledCatalog)
        deepStrictEqual(JSON.parse(json), bundledCatalog)
        return `export const bundledCatalog = JSON.parse(${JSON.stringify(json)})`
      }
    },
    {
      name: 'neutron-window',
      transformIndexHtml: {
        order: 'pre',
        handler() {
          // The native build injects its own content security policy.
          return source('windows/main/index.html')
            .replace(/<meta\s+http-equiv="Content-Security-Policy"[^>]+>/, '')
            .replace(/<script>\s*console\.time\('init'\)\s*<\/script>/, '')
            .replace('/windows/main/entryPoint.tsx', '/bridge/entry.ts')
            .replace('<title>Neutron Studio</title>', '<title>Neutron Studio RS</title>')
            .replace(/<style>[\s\S]*?<\/style>/g, '')
        }
      },
      enforce: 'pre',
      transform(code, id) {
        if (id === here('rs/bridge/webkit/webkit.css')) {
          // A nonce on a static style tag would block the editor and scroll area's runtime styles.
          const boot = source('windows/main/index.html').match(/<style>([\s\S]*?)<\/style>/)?.[1]
          if (!boot) throw new Error('Missing main window styles')
          return source('assets/styles/layer-order.css') + boot + code
        }
        if (id === here('src/renderer/assets/styles/tailwind.css')) {
          return code.replace("@import 'tailwindcss';", "@import 'tailwindcss' source('../../');")
        }
        return null
      }
    },
    uiContractPlugin({ root: here('.') }),
    tanstackRouter({
      target: 'react',
      autoCodeSplitting: true,
      routesDirectory: here('src/renderer/routes'),
      generatedRouteTree: here('src/renderer/routeTree.gen.ts'),
      tmpDir: here('node_modules/.cache/rs-routes'),
      routeFileIgnorePattern: '(__tests__|\\.(test|spec)\\.[jt]sx?$)'
    }),
    tailwindcss(),
    react()
  ],
  resolve: {
    alias: [
      { find: /^@renderer\/services\/PyodideService$/, replacement: here('rs/bridge/python/PyodideService.ts') },
      { find: '@testing-library', replacement: here('node_modules/@testing-library') },
      { find: 'lucide-react', replacement: here('node_modules/lucide-react') },
      { find: 'react', replacement: here('node_modules/react') },
      { find: 'react-dom', replacement: here('node_modules/react-dom') },
      {
        find: '@cherrystudio/provider-registry/data',
        replacement: here('packages/provider-registry/src/bundled-catalog')
      },
      ...aliases
    ]
  },
  worker: { format: 'es' },
  server: {
    host: '127.0.0.1',
    port: 1420,
    strictPort: true,
    fs: {
      allow: ['src/renderer', 'src/shared', 'packages', 'scripts/ui-contract', 'build', 'node_modules', 'rs'].map(here)
    }
  },
  build: {
    outDir: here('rs/dist'),
    target: 'safari17',
    reportCompressedSize: false,
    rolldownOptions: {
      output: {
        minify: { compress: { keepNames: { class: true, function: true } }, mangle: { keepNames: true } },
        codeSplitting: {
          includeDependenciesRecursively: false,
          groups: [
            {
              name: 'icons-models',
              test: /packages\/ui\/src\/components\/icons\/models\/[^/]+\/(?:index|light|dark|avatar)\.tsx$/,
              maxSize: 150_000
            }
          ]
        }
      }
    }
  }
})
