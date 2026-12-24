import { useEffect, useRef, useState, type ReactNode } from 'react'
import { asApiError, logOut } from '../api'
import { browser } from '../addresses'
import Login from '../pages/Login'
import { Badge, Button, Card, ErrorState, Icon, Loading, Menu, Notice, Toasts, useToast, type IconName } from '../ui'
import '../ui/ui.css'
import { Alerts } from './Alerts'
import { DashboardContext } from './context'
import { useData, type AlertsData, type Frame, type LeadData, type LeadsData, type OverviewData, type VisitsData } from './data'
import './dashboard.css'
import { Lead } from './Lead'
import { Leads } from './Leads'
import { ProjectFilter } from './parts'
import { Overview } from './Overview'
import { cameFrom, Link, useAddress, useScroll } from './router'
import { Visits } from './Visits'

export default function Dashboard() {
  return <Toasts><Pages /></Toasts>
}

const TITLES: Record<string, string> = {
  '/overview': 'Overview',
  '/leads': 'Leads',
  '/visits': 'Visits',
  '/alerts': 'Alerts',
}

function Pages() {
  const address = useAddress()
  const [path, query] = address.split('?')
  const part = path === '/dashboard' ? '/overview' : path!.slice('/dashboard'.length)
  const { frame, page, exact, error, loading, reload } = useData(query ? `${part}?${query}` : part)
  const [loggedOut, setLoggedOut] = useState(false)
  const toast = useToast()
  useScroll(exact)
  useFocusOnNewPage(path!, page !== undefined || error !== undefined)

  // The browser may keep a whole page for its Back button, also after logging out.
  useEffect(() => {
    const shown = (event: PageTransitionEvent) => { if (event.persisted) location.reload() }
    window.addEventListener('pageshow', shown)
    return () => window.removeEventListener('pageshow', shown)
  }, [])

  // Such as a starting password that must be changed first.
  const next = error?.more.next
  useEffect(() => { if (next) browser.open(next) }, [next])

  if (loggedOut || error?.status === 401) return <Login />
  if (next) return <Alone><Loading /></Alone>
  if (!frame) return <Alone>{error ? <ErrorState onRetry={reload}>{error.message}</ErrorState> : <Loading />}</Alone>

  async function send<T>(request: Promise<T>) {
    try {
      return await request
    } catch (problem) {
      const error = asApiError(problem)
      if (error.status === 401) setLoggedOut(true)
      else toast('bad', error.message)
    }
  }

  const title = TITLES[part] ?? (page as LeadData | undefined)?.lead.name ?? 'Lead'
  const missing = error?.status === 404
  return (
    <DashboardContext value={{ frame, reload, send }}>
      <title>{`${missing ? 'Not found' : title}: ${frame.brand}`}</title>
      <FrameAround frame={frame} path={path!}>
        {/* A lead's page has its own head, with the name. */}
        {(missing || TITLES[part] || !page) && (
          <div className="page-head card glass">
            {part.startsWith('/leads/') && <Link className="back" href={cameFrom('/dashboard/leads')}>Back to leads</Link>}
            <h1 tabIndex={-1}>{missing ? 'Not found' : title}</h1>
            {!missing && part !== '/leads' && page !== undefined && <ProjectFilter projects={(page as OverviewData).projects} />}
          </div>
        )}
        {frame.switched_off && (
          <Notice tone="bad" title="Your chat link is switched off.">
            Buyers see a message to contact you directly. Please ask the platform admin.
          </Notice>
        )}
        {missing ? <Card><p>{error.message} <Link href="/dashboard/leads">See all leads</Link></p></Card>
          : page ? (
            <div className="page" aria-busy={loading}>
              {error && (
                <div role="alert">
                  <Notice tone="bad" title="This page may be old.">
                    {error.message} <Button onClick={reload}>Try again</Button>
                  </Notice>
                </div>
              )}
              {part === '/overview' ? <Overview data={page as OverviewData} />
                : part === '/leads' ? <Leads data={page as LeadsData} exact={exact} />
                : part === '/visits' ? <Visits data={page as VisitsData} />
                : part === '/alerts' ? <Alerts data={page as AlertsData} />
                : <Lead key={part} data={page as LeadData} />}
            </div>
          )
          : <Card>{error ? <ErrorState onRetry={reload}>{error.message}</ErrorState> : <Loading />}</Card>}
      </FrameAround>
    </DashboardContext>
  )
}

/** Before the menu is there. */
const Alone = ({ children }: { children: ReactNode }) => <main className="alone"><Card>{children}</Card></main>

/** Without a real page load, the keyboard and screen readers must be told of a new page. */
function useFocusOnNewPage(path: string, ready: boolean) {
  const before = useRef(path)
  useEffect(() => {
    if (before.current === path || !ready) return
    before.current = path
    document.querySelector<HTMLElement>('main h1')?.focus({ preventScroll: true })
  }, [path, ready])
}

/** The side menu fits next to the pages only on a wide screen. dashboard.css has the same
 *  number for the pages made by Rust. */
const WIDE = '(min-width: 900px)'
function useWide() {
  const [wide, setWide] = useState(() => matchMedia(WIDE).matches)
  useEffect(() => {
    const query = matchMedia(WIDE)
    const changed = () => setWide(query.matches)
    query.addEventListener('change', changed)
    return () => query.removeEventListener('change', changed)
  }, [])
  return wide
}

type Place = { href: string; label: string; icon: IconName }
const MENU: Place[] = [
  { href: '/dashboard', label: 'Overview', icon: 'overview' },
  { href: '/dashboard/leads', label: 'Leads', icon: 'leads' },
  { href: '/dashboard/visits', label: 'Visits', icon: 'visits' },
  { href: '/dashboard/alerts', label: 'Alerts', icon: 'alerts' },
]
/** These open the old pages, with the same login. On a phone they are behind "More". */
const MORE: Place[] = [
  { href: '/dashboard/projects', label: 'Projects', icon: 'projects' },
  { href: '/dashboard/campaigns', label: 'Campaigns', icon: 'campaigns' },
]
/** Only shown to owners. Rust refuses them for everybody else. */
const OWNER: Place[] = [
  { href: '/dashboard/connection', label: 'Connection', icon: 'connection' },
  { href: '/dashboard/settings', label: 'Settings', icon: 'settings' },
  { href: '/dashboard/users', label: 'Users', icon: 'users' },
]

/** templates/layout.html has the same frame for the pages made by Rust. */
function FrameAround({ frame, path, children }: { frame: Frame; path: string; children: ReactNode }) {
  const wide = useWide()
  const toast = useToast()
  const more = frame.owner ? [...MORE, ...OWNER] : MORE

  async function leave() {
    try {
      const { next } = await logOut(frame.csrf)
      sessionStorage.clear() // half-typed text and scroll positions
      browser.open(next)
    } catch (problem) {
      const error = asApiError(problem)
      if (error.status === 401) browser.open('/login')
      else toast('bad', error.message)
    }
  }

  const link = ({ href, label, icon }: Place) => {
    const active = path === href || (href === '/dashboard/leads' && path.startsWith('/dashboard/leads/'))
    return (
      <Link key={href} href={href} aria-current={active ? 'page' : undefined}>
        <Icon name={icon} />
        <span>{label}</span>
        {label === 'Alerts' && frame.open_alerts > 0 && <> <span className="count">{frame.open_alerts}</span> <span className="visually-hidden">open</span></>}
      </Link>
    )
  }
  const builder = (
    <>
      <span className="brand">{frame.brand}</span>
      <Badge tone={frame.connected ? 'good' : 'neutral'}>{frame.connected ? 'Connected' : 'Built-in'}</Badge>
    </>
  )

  return (
    <div className="frame">
      <a className="skip button main" href="#content">Skip to the page</a>
      {wide ? (
        <header className="side glass">
          <div className="builder">{builder}</div>
          <nav aria-label="Dashboard">{[...MENU, ...more].map(link)}</nav>
          <Menu up label={frame.user} items={[
            { label: 'Change password', onSelect: () => browser.open('/password') },
            { label: 'Log out', onSelect: leave },
          ]} />
        </header>
      ) : <header className="phone-head glass">{builder}</header>}
      <main id="content" tabIndex={-1}>{children}</main>
      {!wide && (
        <nav className="bar glass dense" aria-label="Dashboard">
          {MENU.map(link)}
          <More>
            {more.map(link)}
            <hr />
            <p className="muted">{frame.user}</p>
            <a href="/password">Change password</a>
            <button type="button" onClick={leave}>Log out</button>
          </More>
        </nav>
      )}
    </div>
  )
}

/** The other pages on a phone. Escape and a touch next to it close it. */
function More({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false)
  const box = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!open) return
    const outside = (event: PointerEvent) => {
      if (!box.current!.contains(event.target as Node)) setOpen(false)
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      setOpen(false)
      box.current!.querySelector('button')!.focus()
    }
    document.addEventListener('pointerdown', outside)
    document.addEventListener('keydown', escape)
    return () => {
      document.removeEventListener('pointerdown', outside)
      document.removeEventListener('keydown', escape)
    }
  }, [open])
  return (
    <div ref={box} className="menu up">
      <button type="button" className="more-button" aria-expanded={open} aria-controls="more" onClick={() => setOpen(!open)}>
        <Icon name="more" /><span>More</span>
      </button>
      {open && <div id="more" className="menu-list glass dense">{children}</div>}
    </div>
  )
}
