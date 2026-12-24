import type { AnchorHTMLAttributes, ButtonHTMLAttributes } from 'react'

/** `main` is the one most important button on a page. */
type Look = { look?: 'main' | 'plain' | 'danger'; wide?: boolean }

const classes = ({ look = 'plain', wide }: Look) => `button ${look}${wide ? ' wide' : ''}`

type ButtonProps = Look & ButtonHTMLAttributes<HTMLButtonElement> & {
  /** Shows a spinner and ignores clicks. The button keeps the keyboard focus. */
  busy?: boolean
}

export function Button({ look, wide, busy = false, children, onClick, ...rest }: ButtonProps) {
  return (
    <button
      type="button"
      {...rest}
      className={classes({ look, wide })}
      aria-busy={busy || undefined}
      aria-disabled={busy || rest['aria-disabled'] || undefined}
      onClick={(event) => (busy ? event.preventDefault() : onClick?.(event))}
    >
      {busy && <span className="spinner" aria-hidden="true" />}
      {children}
    </button>
  )
}

/** Looks like a button, but opens another page. */
export function ButtonLink({ look, wide, ...rest }: Look & AnchorHTMLAttributes<HTMLAnchorElement>) {
  return <a {...rest} className={classes({ look, wide })} />
}
