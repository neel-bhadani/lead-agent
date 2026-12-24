import type { ReactNode } from 'react'
import type { Tone } from './Badge'

/** Something the reader should know before the rest of the page. */
export function Notice({ tone = 'attention', title, children }: { tone?: Tone; title: string; children?: ReactNode }) {
  return (
    <div className={`notice ${tone}`}>
      <strong>{title}</strong>{children && <p>{children}</p>}
    </div>
  )
}
