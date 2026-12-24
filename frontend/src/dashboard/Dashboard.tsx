import { useEffect, useRef, useState } from 'react'
import { asApiError, logOut } from '../api'
import { browser } from '../addresses'
import Login from '../pages/Login'
import { Badge, Button, ErrorState, Loading, Menu, Notice, Toasts, useToast } from '../ui'
import '../ui/ui.css'
import { Alerts } from './Alerts'
import { DashboardContext } from './context'
import { useData, type AlertsData, type Frame, type LeadData, type LeadsData, type OverviewData, type VisitsData } from './data'
import './dashboard.css'
import { Lead } from './Lead'
import { Leads } from './Leads'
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
  if (next) return <Loading />
  if (!frame) return error ? <ErrorState onRetry={reload}>{error.message}</ErrorState> : <Loading />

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
        {part.startsWith('/leads/') && <Link className="back" href={cameFrom('/dashboard/leads')}>Back to leads</Link>}
        {/* A lead's page has its name in its own heading. */}
        {(missing || TITLES[part] || !page) && <h1 tabIndex={-1}>{missing ? 'Not found' : title}</h1>}
        {frame.switched_off && (
          <Notice tone="bad" title="Your chat link is switched off.">
            Buyers see a message to contact you directly. Please ask the platform admin.
          </Notice>
        )}
        {missing ? <p>{error.message} <Link href="/dashboard/leads">See all leads</Link></p>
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
          : error ? <ErrorState onRetry={reload}>{error.message}</ErrorState>
          : <Loading />}
      </FrameAround>
    </DashboardContext>
  )
}

/** Without a real page load, the keyboard and screen readers must be told of a new page. */
function useFocusOnNewPage(path: string, ready: boolean) {
  const before = useRef(path)
  useEffect(() => {
    if (before.current === path || !ready) return
    before.current = path
    document.querySelector<HTMLElement>('main h1')?.focus({ preventScroll: true })
  }, [path, ready])
}

/** The side menu fits next to the tables only on a wide screen. */
const WIDE = '(min-width: 1024px)'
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

const MENU = [
  { href: '/dashboard', label: 'Overview' },
  { href: '/dashboard/leads', label: 'Leads' },
  { href: '/dashboard/visits', label: 'Visits' },
  { href: '/dashboard/alerts', label: 'Alerts' },
  // These open the old pages, with the same login.
  { href: '/dashboard/projects', label: 'Projects' },
  { href: '/dashboard/campaigns', label: 'Campaigns' },
]
/** Only shown to owners. Rust refuses them for everybody else. */
const OWNER_MENU = [
  { href: '/dashboard/connection', label: 'Connection' },
  { href: '/dashboard/settings', label: 'Settings' },
  { href: '/dashboard/users', label: 'Users' },
]

function FrameAround({ frame, path, children }: { frame: Frame; path: string; children: React.ReactNode }) {
  const wide = useWide()
  const [open, setOpen] = useState(false)
  const opener = useRef<HTMLDivElement>(null)
  const toast = useToast()
  const { open_alerts: alerts } = frame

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
  const items = frame.owner ? [...MENU, ...OWNER_MENU] : MENU
  const active = (href: string) => path === href || (href === '/dashboard/leads' && path.startsWith('/dashboard/leads/'))

  return (
    <div
      className="frame"
      onKeyDown={(event) => {
        if (event.key !== 'Escape' || wide || !open) return
        setOpen(false)
        opener.current?.querySelector('button')?.focus()
      }}
    >
      <a className="skip" href="#content">Skip to the page</a>
      <header className="top">
        <span className="monogram" aria-hidden="true">{frame.initial}</span>
        <span className="who">
          <span className="brand">{frame.brand}</span>
          <Badge tone={frame.connected ? 'good' : 'neutral'}>{frame.connected ? 'Connected' : 'Built-in'}</Badge>
        </span>
        <Link className="alert-count" href="/dashboard/alerts">
          <strong>{alerts}</strong> {alerts === 1 ? 'open alert' : 'open alerts'}
        </Link>
        {wide ? (
          <Menu label={frame.user} items={[
            { label: 'Change password', onSelect: () => browser.open('/password') },
            { label: 'Log out', onSelect: leave },
          ]} />
        ) : (
          <div ref={opener}>
            <Button aria-expanded={open} aria-controls="menu" onClick={() => setOpen(!open)}>Menu</Button>
          </div>
        )}
      </header>
      <div id="menu" className="side" hidden={!wide && !open}>
        <nav aria-label="Dashboard">
          {items.map(({ href, label }) => (
            <Link key={href} href={href} aria-current={active(href) ? 'page' : undefined} onClick={() => setOpen(false)}>
              {label}
              {label === 'Alerts' && alerts > 0 && <span className="count">{alerts}<span className="visually-hidden"> open</span></span>}
            </Link>
          ))}
        </nav>
        {!wide && (
          <div className="side-user">
            <p>{frame.user}</p>
            <a href="/password">Change password</a>
            <Button onClick={leave}>Log out</Button>
          </div>
        )}
      </div>
      <main id="content" tabIndex={-1}>{children}</main>
    </div>
  )
}
