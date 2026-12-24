import { useEffect, useRef, useState, type MouseEvent, type ReactNode } from 'react'
import { CampaignReport, ConfirmVisit, LateChat, MatchAndVisit } from '../book/pictures'
import { useBook } from '../book/useBook'
import '../ui/ui.css'
import '../book/book.css'
import { Sky } from '../sky/Sky'
import { Button, ButtonLink } from '../ui'

const DEMO = '/c/demo-homes'
const TryTheDemo = ({ look = 'main' }: { look?: 'main' | 'plain' }) => <ButtonLink look={look} href={DEMO}>Try the demo</ButtonLink>

/** `id` is the page's own link: /#how-it-works. Don't change one, somebody may have saved it. */
const PAGES: { id: string; title: string; text: ReactNode; picture?: ReactNode }[] = [
  {
    id: 'cover',
    title: 'Reply to every property enquiry, day or night',
    text: (
      <>
        <p>An AI assistant that talks to your buyers, shows your projects and books site visits.</p>
        <div className="book-buttons"><TryTheDemo /><ButtonLink href="/login">Log in</ButtonLink></div>
      </>
    ),
  },
  {
    id: 'the-problem',
    title: 'A slow reply can lose a buyer',
    text: <p>Enquiries arrive in the evening, on Sundays and during site visits. Your team can't answer every one straight away. Your assistant can.</p>,
    picture: <LateChat />,
  },
  {
    id: 'how-it-works',
    title: 'From first message to site visit',
    text: (
      <ol>
        <li>A buyer asks: "2 BHK in Baner under 90 lakh?"</li>
        <li>The assistant shows matching homes from your own list.</li>
        <li>The buyer picks a day, and your sales team gets the details.</li>
      </ol>
    ),
    picture: <MatchAndVisit />,
  },
  {
    id: 'for-your-team',
    title: 'Everything in one place',
    text: (
      <>
        <ul>
          <li>All your projects: flats, villas, shops, offices and plots</li>
          <li>Works with your CRM, or use ours</li>
          <li>See which ad brought each lead, visit and sale</li>
        </ul>
        <p className="small-print">CRM setup depends on your CRM's API.</p>
      </>
    ),
    picture: <CampaignReport />,
  },
  {
    id: 'in-control',
    title: 'You stay in control',
    text: (
      <>
        <ul>
          <li>It shares only the prices and details you have saved</li>
          <li>It books a visit only after the buyer confirms</li>
          <li>Your team takes over whenever a buyer wants a person</li>
        </ul>
        <div className="book-buttons"><TryTheDemo /></div>
      </>
    ),
    picture: <ConfirmVisit />,
  },
]
const IDS = PAGES.map(({ id }) => id)
const LAST = PAGES.length - 1

export default function Landing() {
  const book = useRef<HTMLDivElement>(null)
  const { page, go, turn, ready } = useBook(IDS, book)
  const drawn = useDrawnSkies(page, turn !== undefined)
  useRoomForBars(book)

  const open = (event: MouseEvent, index: number) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey) return
    event.preventDefault()
    go(index)
  }

  return (
    <div ref={book} className="book" data-ready={ready || undefined} data-turn={turn && (turn.forward ? 'forward' : 'back')}>
      <header className="book-top glass">
        <span className="book-name">Property assistant</span>
        <TryTheDemo look="plain" />
        <a className="book-login" href="/login">Log in</a>
      </header>
      <main>
        {PAGES.map(({ id, title, text, picture }, index) => {
          const Title = index === 0 ? 'h1' : 'h2'
          const state = index === page ? 'open' : index === turn?.from ? 'leaving' : ''
          return (
            <section key={id} id={id} className={`page ${state}`} aria-labelledby={`${id}-title`} inert={ready && index !== page}>
              <div className="side words">
                <div className="words-inner">
                  <Title id={`${id}-title`} tabIndex={-1}>{title}</Title>
                  {text}
                </div>
              </div>
              <div className={picture ? 'side view' : 'side view cover-view'}>
                {index === 0 ? <Sky asleep={page !== 0 && !turn} /> : drawn.has(index) && <Sky still />}
                {picture}
              </div>
            </section>
          )
        })}
      </main>
      <nav className="book-controls glass" aria-label="Pages">
        <Button aria-disabled={page === 0} onClick={() => go(page - 1)}>Back</Button>
        <div className="book-place">
          <ul>
            {PAGES.map(({ id, title }, index) => (
              <li key={id}>
                <a href={`#${id}`} aria-current={index === page ? 'page' : undefined} onClick={(event) => open(event, index)}>
                  <span className="visually-hidden">Page {index + 1}: {title}</span>
                </a>
              </li>
            ))}
          </ul>
          <p role="status">{page + 1} of {PAGES.length}<span className="visually-hidden">: {PAGES[page]!.title}</span></p>
        </div>
        <Button aria-disabled={page === LAST} onClick={() => go(page + 1)}>Next</Button>
      </nav>
    </div>
  )
}

/** Drawing a sky takes a moment, so it never happens during a page-turn: first the open
 *  page gets its sky, and a little later the pages next to it. */
function useDrawnSkies(page: number, turning: boolean) {
  const [drawn, setDrawn] = useState<ReadonlySet<number>>(new Set())
  useEffect(() => {
    if (turning) return
    const add = (...pages: number[]) => setDrawn((old) => (pages.every((p) => old.has(p)) ? old : new Set([...old, ...pages])))
    add(page)
    const timer = setTimeout(add, 250, page - 1, page + 1)
    return () => clearTimeout(timer)
  }, [page, turning])
  return drawn
}

/** The bars lie on top of the pages. With large text they get higher, and the pages must
 *  keep that much room free. */
function useRoomForBars(book: { current: HTMLElement | null }) {
  useEffect(() => {
    const box = book.current!
    const measure = () => {
      for (const [name, bar] of [['--top', '.book-top'], ['--bottom', '.book-controls']] as const) {
        box.style.setProperty(name, `${box.querySelector<HTMLElement>(bar)!.offsetHeight}px`)
      }
    }
    const sizes = new ResizeObserver(measure)
    box.querySelectorAll('.glass').forEach((bar) => sizes.observe(bar))
    return () => sizes.disconnect()
  }, [book])
}
