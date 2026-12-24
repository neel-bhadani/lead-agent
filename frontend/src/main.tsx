import { StrictMode, type ComponentType } from 'react'
import { createRoot, hydrateRoot } from 'react-dom/client'
import { isDashboard } from './addresses'
import './theme/fonts.css'
import './theme/tokens.css'
import './theme/base.css'

/** Rust decides who may open an address. It also sends these files for a private page when
 *  nobody is logged in. The dashboard then shows the login, and so does every other address. */
const pages: Record<string, () => Promise<{ default: ComponentType }>> = {
  '/': () => import('./pages/Landing'),
  '/password': () => import('./pages/Password'),
}
const load = pages[location.pathname]
  ?? (isDashboard(location.pathname) ? () => import('./dashboard/Dashboard') : () => import('./pages/Login'))

load().then(({ default: Page }) => {
  const root = document.getElementById('root')!
  const page = <StrictMode><Page /></StrictMode>
  // The build has already written the main page into its HTML (see prerender.mjs).
  if (root.firstElementChild) hydrateRoot(root, page)
  else createRoot(root).render(page)
})
