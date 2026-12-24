import { useEffect, useId, useRef, useState, type KeyboardEvent } from 'react'
import { Button } from './Button'

export type MenuItem = { label: string; onSelect: () => void }

/** Up, Down, Home and End move, Escape closes, as in other menus. */
export function Menu({ label, items }: { label: string; items: MenuItem[] }) {
  const [open, setOpen] = useState(false)
  const box = useRef<HTMLDivElement>(null)
  const id = useId()
  const buttons = () => [...box.current!.querySelectorAll<HTMLElement>('[role=menuitem]')]
  const opener = () => box.current!.querySelector<HTMLElement>('[aria-haspopup]')!

  useEffect(() => {
    if (!open) return
    buttons()[0]?.focus()
    const outside = (event: PointerEvent) => {
      if (!box.current!.contains(event.target as Node)) setOpen(false)
    }
    document.addEventListener('pointerdown', outside)
    return () => document.removeEventListener('pointerdown', outside)
  }, [open])

  const onKeyDown = (event: KeyboardEvent) => {
    if (!open) {
      if (event.key === 'ArrowDown') { event.preventDefault(); setOpen(true) }
      return
    }
    if (event.key === 'Tab') return setOpen(false)
    if (event.key === 'Escape') { setOpen(false); return opener().focus() }
    const all = buttons()
    const now = all.indexOf(document.activeElement as HTMLElement)
    const next = { ArrowDown: now + 1, ArrowUp: now - 1, Home: 0, End: -1 }[event.key]
    if (next === undefined) return
    event.preventDefault()
    all.at(next % all.length)?.focus()
  }

  return (
    <div ref={box} className="menu" onKeyDown={onKeyDown}>
      <Button aria-haspopup="menu" aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => setOpen(!open)}>
        {label}
      </Button>
      {open && (
        <div id={id} role="menu" aria-label={label} className="menu-list">
          {items.map((item) => (
            <button key={item.label} type="button" role="menuitem" tabIndex={-1}
              onClick={() => { setOpen(false); opener().focus(); item.onSelect() }}>
              {item.label}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}
