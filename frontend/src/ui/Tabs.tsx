import type { AnchorHTMLAttributes, ComponentType } from 'react'

export type Tab = { href: string; label: string; count?: number; current: boolean }
type TabsProps = { label: string; tabs: Tab[]; link?: ComponentType<AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }> | 'a' }

/** Parts of one page. They are links, so each part has its own address. */
export function Tabs({ label, tabs, link: Link = 'a' }: TabsProps) {
  return (
    <nav className="tabs" aria-label={label}>
      {tabs.map(({ href, label, count, current }) => (
        <Link key={href} href={href} aria-current={current ? 'true' : undefined}>
          {label} {count !== undefined && <span className="count">{count}</span>}
        </Link>
      ))}
    </nav>
  )
}
