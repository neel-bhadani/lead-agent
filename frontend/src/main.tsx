import { lazy, StrictMode, Suspense } from 'react'
import { createRoot } from 'react-dom/client'
import { isDashboard } from './addresses'
import './theme/tokens.css'
import './theme/base.css'

/** Rust decides who may open an address. It also sends these files for a private page when
 *  nobody is logged in. The dashboard then shows the login, and so does every other address. */
const pages: Record<string, ReturnType<typeof lazy>> = {
  '/': lazy(() => import('./pages/Landing')),
  '/password': lazy(() => import('./pages/Password')),
}
const Page = pages[location.pathname]
  ?? (isDashboard(location.pathname)
    ? lazy(() => import('./dashboard/Dashboard'))
    : lazy(() => import('./pages/Login')))

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Suspense>
      <Page />
    </Suspense>
  </StrictMode>,
)
