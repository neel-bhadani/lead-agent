import type { ReactNode } from 'react'
import { ToneIcon, type Tone } from './icons'

/** Something the reader should know before the rest of the page. */
export function Notice({ tone = 'attention', title, children }: { tone?: Tone; title: string; children?: ReactNode }) {
  return (
    <div className={`notice ${tone}`}>
      <ToneIcon tone={tone} />
      <div><strong>{title}</strong>{children && <p>{children}</p>}</div>
    </div>
  )
}
