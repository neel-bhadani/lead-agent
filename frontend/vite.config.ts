import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { brotliCompressSync } from 'node:zlib'
import react from '@vitejs/plugin-react'
import type { Plugin } from 'vite'
import { defineConfig } from 'vitest/config'

/** Saves a smaller copy (.br) next to each script and stylesheet. axum sends that one. */
function brotli(): Plugin {
  return {
    name: 'brotli',
    apply: 'build',
    writeBundle({ dir }) {
      const folder = join(dir!, 'assets')
      for (const name of readdirSync(folder)) {
        if (!/\.(js|css|svg)$/.test(name)) continue
        const file = join(folder, name)
        writeFileSync(`${file}.br`, brotliCompressSync(readFileSync(file)))
      }
    },
  }
}

export default defineConfig({
  plugins: [react(), brotli()],
  build: {
    // The security headers allow only files, no data: addresses.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    // prerender.mjs reads the names of the files from it.
    manifest: true,
  },
  server: {
    // While developing, Vite shows the React pages and axum does the rest.
    proxy: {
      '^/(api|c|admin|logout)(/|\\?|$)': 'http://127.0.0.1:3000',
      // The pages of the dashboard that are not React yet
      '^/dashboard/(?!leads|visits|alerts)': 'http://127.0.0.1:3000',
      '^/(brand|style|chat|dashboard)\\.(css|js)$': 'http://127.0.0.1:3000',
    },
  },
  test: {
    environment: 'jsdom',
    setupFiles: 'src/tests/setup.ts',
    restoreMocks: true,
  },
})
