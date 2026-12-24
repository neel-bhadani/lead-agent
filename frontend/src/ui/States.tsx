import type { ReactNode } from 'react'
import { Button } from './Button'
import { ToneIcon } from './icons'

export function Loading({ children = 'Loading' }: { children?: string }) {
  return (
    <div className="state" role="status">
      <span className="spinner" aria-hidden="true" />
      <p>{children}</p>
    </div>
  )
}

/** Says why there is nothing here, and what to do about it. */
export function Empty({ title, children, action }: { title: string; children: string; action?: ReactNode }) {
  return <div className="state"><h2>{title}</h2><p>{children}</p>{action}</div>
}

export function ErrorState({ children, onRetry }: { children: string; onRetry?: () => void }) {
  return (
    <div className="state bad" role="alert">
      <ToneIcon tone="bad" />
      <h2>This could not be loaded</h2>
      <p>{children}</p>
      {onRetry && <Button onClick={onRetry}>Try again</Button>}
    </div>
  )
}
