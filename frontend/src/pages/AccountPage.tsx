import type { ReactNode } from 'react'
import { Sky } from '../sky/Sky'
import { ToneIcon } from '../ui/icons'
import '../ui/ui.css'
import './account.css'

/** The frame of the login and password pages: one card in front of a still sky. */
export function AccountPage({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="account">
      <title>{title}</title>
      <Sky still />
      <a className="account-name" href="/">Property assistant</a>
      <main className="card">{children}</main>
    </div>
  )
}

/** Always on the page, because screen readers only read out a change. */
export function FormError({ children }: { children: string }) {
  return (
    <div role="alert">
      {children && <p className="field-error"><ToneIcon tone="bad" />{children}</p>}
    </div>
  )
}
