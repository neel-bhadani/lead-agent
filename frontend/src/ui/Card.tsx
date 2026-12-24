import type { ReactNode } from 'react'

/** A piece of glass. In another card it becomes a lighter area. */
export function Card({ title, children }: { title?: string; children: ReactNode }) {
  return (
    <section className="card glass">
      {title && <h2 className="card-title">{title}</h2>}
      {children}
    </section>
  )
}
