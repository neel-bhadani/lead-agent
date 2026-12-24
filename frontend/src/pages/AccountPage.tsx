import type { ReactNode } from 'react'
import '../ui/ui.css'
import './account.css'

/** The frame of the login and password pages: one glass card in the middle. */
export function AccountPage({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="account">
      <title>{title}</title>
      <main className="card glass">
        <a className="account-name" href="/">Property assistant</a>
        {children}
      </main>
    </div>
  )
}

/** Always on the page, because screen readers only read out a change. */
export function FormError({ children }: { children: string }) {
  return (
    <div role="alert">
      {children && <p className="field-error">{children}</p>}
    </div>
  )
}
