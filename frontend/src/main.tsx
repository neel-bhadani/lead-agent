import { lazy, StrictMode, Suspense } from 'react'
import { createRoot } from 'react-dom/client'
import './theme/tokens.css'
import './theme/base.css'

/** Rust decides who may open an address. It also sends these files for a private page when
 *  nobody is logged in, so every other address shows the login page. */
const pages: Record<string, ReturnType<typeof lazy>> = {
  '/': lazy(() => import('./pages/Landing')),
  '/password': lazy(() => import('./pages/Password')),
}
const Page = pages[location.pathname] ?? lazy(() => import('./pages/Login'))

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Suspense>
      <Page />
    </Suspense>
  </StrictMode>,
)
