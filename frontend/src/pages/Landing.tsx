import { useEffect, useRef, useState } from 'react'
import { Building } from '../landing/Building'
import { FLOORS, type FloorText } from '../landing/floors'
import '../ui/ui.css'
import '../landing/landing.css'
import { Badge, Button, ButtonLink } from '../ui'

const TOP = FLOORS.length - 1

/** The main page: a building where each floor explains one thing the app does. */
export default function Landing() {
  const [open, setOpen] = useState(0)
  const tower = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const step = { ArrowUp: 1, ArrowDown: -1 }[event.key]
      if (!step || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
      // On a small screen the same keys must still move the page, unless the visitor is
      // already using the building.
      const focused = document.activeElement
      const page = document.documentElement
      if (!tower.current!.contains(focused) && page.scrollHeight > page.clientHeight) return
      const next = open + step
      if (next < 0 || next > TOP) return
      event.preventDefault()
      setOpen(next)
      if (focused?.matches('.floor')) {
        tower.current!.querySelector<HTMLElement>(`[data-floor="${next + 1}"]`)!.focus({ preventScroll: true })
      }
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [open])

  return (
    <div className="landing">
      <header>
        <span>Property assistant</span>
        <a href="/login">Log in</a>
      </header>
      <main className="tower" ref={tower}>
        <h1>From first message to site visit, one floor at a time</h1>
        <Building open={open} onOpen={setOpen} />
        <div className="room glass">
          {/* All texts, unseen, so the card is always as high as the longest one and the
              page never jumps. */}
          {FLOORS.map((floor) => <div key={floor.title} className="room-size" aria-hidden="true"><Room {...floor} /></div>)}
          <div aria-live="polite" aria-atomic="true"><Room {...FLOORS[open]!} /></div>
        </div>
        <ButtonLink look="main" href="/c/demo-homes">Try the demo</ButtonLink>
        <div className="up-down">
          <Button aria-disabled={open === TOP} onClick={() => setOpen(Math.min(open + 1, TOP))}>
            <span>Go up</span><Arrow d="M12 19V5M5 12l7-7 7 7" />
          </Button>
          <Button aria-disabled={open === 0} onClick={() => setOpen(Math.max(open - 1, 0))}>
            <span>Go down</span><Arrow d="M12 5v14M5 12l7 7 7-7" />
          </Button>
        </div>
        <p className="demo-note">The demo is a made-up builder, so don't use a real phone number.</p>
      </main>
    </div>
  )
}

/** What the open floor is about, with an example. */
function Room({ title, text, example }: FloorText) {
  return (
    <>
      <h2>{title}</h2>
      <p>{text}</p>
      <p className="example">
        {example.map(({ text, tone }) => tone ? <Badge key={text} tone={tone}>{text}</Badge> : <span key={text}>{text}</span>)}
      </p>
    </>
  )
}

/** Phones show an arrow instead of the words. */
const Arrow = ({ d }: { d: string }) => <svg viewBox="0 0 24 24" aria-hidden="true"><path d={d} /></svg>
