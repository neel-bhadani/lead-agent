// Runs after "vite build". Makes dist/landing.html: the main page with all its text in the
// HTML, for search engines and slow connections. React then takes over the same page.
import { readFileSync, writeFileSync } from 'node:fs'
import { createElement, StrictMode } from 'react'
import { renderToString } from 'react-dom/server'
import { createServer } from 'vite'

const PAGE = 'src/pages/Landing.tsx'

const vite = await createServer({ server: { middlewareMode: true }, appType: 'custom', logLevel: 'error' })
const { default: Landing } = await vite.ssrLoadModule(`/${PAGE}`)
const html = renderToString(createElement(StrictMode, null, createElement(Landing)))
await vite.close()

// The styles and scripts of the page and everything it imports, so nothing jumps.
const manifest = JSON.parse(readFileSync('dist/.vite/manifest.json', 'utf8'))
const styles = new Set()
const scripts = new Set()
const seen = new Set()
function collect(name) {
  if (seen.has(name)) return
  seen.add(name)
  const { file, css = [], imports = [], isEntry } = manifest[name]
  imports.forEach(collect)
  if (isEntry) return // already in index.html
  scripts.add(file)
  css.forEach((style) => styles.add(style))
}
collect(PAGE)

function replaceOnce(text, from, to) {
  if (text.split(from).length !== 2) throw new Error(`index.html must have this once: ${from}`)
  return text.replace(from, () => to)
}

let page = readFileSync('dist/index.html', 'utf8')
page = replaceOnce(page, '<title>Property assistant</title>', '<title>Property assistant for builders</title>')
page = replaceOnce(page, '</head>', [
  ...[...styles].map((file) => `<link rel="stylesheet" crossorigin href="/${file}">`),
  ...[...scripts].map((file) => `<link rel="modulepreload" crossorigin href="/${file}">`),
  '</head>',
].join('\n    '))
page = replaceOnce(page, '<div id="root"></div>', `<div id="root">${html}</div>`)
// Without JavaScript the text of the first floor and both links still work.
page = replaceOnce(page, '<noscript><p>Please turn on JavaScript to use this page.</p></noscript>', '')
writeFileSync('dist/landing.html', page)
