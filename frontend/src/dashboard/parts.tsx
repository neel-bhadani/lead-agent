import { useRef, useState } from 'react'
import { Badge, Button, Notice, Select, Table, useToast, type Column } from '../ui'
import type { Tone } from '../ui/icons'
import { useDashboard } from './context'
import { markDone, type AlertRow, type Choice, type LeadRow, type Status, type VisitRow } from './data'
import { go, Link, useAddress, withFilters } from './router'

export function Phone({ number }: { number: string | null }) {
  return number ? <a className="nowrap" href={`tel:${number}`}>{number}</a> : <span className="muted">No phone yet</span>
}

/** The address has the project, so it is also kept for the links to other lists. */
export function ProjectFilter({ projects }: { projects: Choice[] }) {
  const address = useAddress()
  const chosen = new URLSearchParams(address.split('?')[1]).get('project') ?? ''
  if (projects.length < 2) return null
  return (
    <div className="filters">
      <Select label="Project" value={chosen} onChange={(event) => go(withFilters(address, { project: event.target.value }))}>
        <option value="">All projects</option>
        {projects.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
      </Select>
    </div>
  )
}

const TONES: Record<Status['key'], Tone> = {
  attention: 'attention', sold: 'good', booked: 'good', interested: 'neutral', new: 'neutral',
}
export const LeadStatus = ({ status }: { status: Status }) => <Badge tone={TONES[status.key]}>{status.label}</Badge>

const LEAD_COLUMNS: Column<LeadRow>[] = [
  { label: 'Name', title: true, cell: (lead) => (
    <><Link className="name" href={`/dashboard/leads/${lead.id}`}>{lead.name}</Link>{lead.demo && <> <Badge>Demo data</Badge></>}</>
  ) },
  { label: 'Phone', cell: (lead) => <Phone number={lead.phone} /> },
  { label: 'Area', cell: (lead) => lead.area },
  { label: 'BHK', cell: (lead) => lead.bhk },
  { label: 'Budget', cell: (lead) => <span className="nowrap">{lead.budget}</span> },
  { label: 'Campaign', cell: (lead) => lead.campaign },
  { label: 'Status', cell: (lead) => <LeadStatus status={lead.status} /> },
  { label: 'Last message', cell: (lead) => lead.last_message },
]
export const LeadTable = ({ caption, leads }: { caption: string; leads: LeadRow[] }) => (
  <Table caption={caption} columns={LEAD_COLUMNS} rows={leads} rowKey={(lead) => lead.id} />
)

/** Everything there is to know about a visit's state, always in words. */
export function VisitState({ visit }: { visit: VisitRow }) {
  return (
    <span className="badges">
      {visit.not_booked ? <Badge tone={visit.refused ? 'bad' : 'attention'}>{visit.not_booked}</Badge> : <Badge tone="good">Booked</Badge>}
      {visit.problem && <Badge tone="bad">{visit.problem}</Badge>}
      {visit.other_list && <Badge>{visit.other_list}</Badge>}
    </span>
  )
}

const VISIT_COLUMNS: Column<VisitRow>[] = [
  { label: 'Buyer', title: true, cell: (visit) => <Link className="name" href={`/dashboard/leads/${visit.lead_id}`}>{visit.name}</Link> },
  { label: 'Phone', cell: (visit) => <Phone number={visit.phone} /> },
  { label: 'Date', cell: (visit) => <span className="nowrap">{visit.date}</span> },
  { label: 'Time', cell: (visit) => visit.time },
  { label: 'Project', cell: (visit) => <span>{visit.project_name}<br /><small>{visit.unit}</small></span> },
  { label: 'Status', cell: (visit) => <VisitState visit={visit} /> },
]
export const VisitTable = ({ caption, visits }: { caption: string; visits: VisitRow[] }) => (
  <Table caption={caption} columns={VISIT_COLUMNS} rows={visits}
    rowKey={(visit) => `${visit.lead_id} ${visit.starts_at} ${visit.project_name} ${visit.unit}`} />
)

export function VisitWarning({ count, link = false }: { count: number; link?: boolean }) {
  if (count === 0) return null
  return (
    <Notice tone="bad" title={`${count} upcoming ${count === 1 ? 'visit is' : 'visits are'} for something that is now sold out or hidden.`}>
      Please contact the buyer. {link && <Link href="/dashboard/visits">See the visits</Link>}
    </Notice>
  )
}

export const otherListText = (connected: boolean) =>
  (connected
    ? 'You are in Connected mode, so your project list now comes from your CRM. These visits were booked for your Built-in projects or for another CRM.'
    : 'You are in Built-in mode. These visits were booked for projects from a CRM that is not connected now.')
  + " The assistant doesn't offer those projects now, and this app doesn't know if they are still for sale. Please check each visit with your team."

/** Moves the focus once React has shown the new data. */
export const afterShown = (find: () => HTMLElement | null) =>
  setTimeout(() => find()?.focus({ preventScroll: true }))

export function AlertList({ alerts, onLeadPage = false }: { alerts: AlertRow[]; onLeadPage?: boolean }) {
  const { frame, reload, send } = useDashboard()
  const [busy, setBusy] = useState<number>()
  const list = useRef<HTMLUListElement>(null)
  const toast = useToast()

  async function done(id: number) {
    setBusy(id)
    const saved = await send(markDone(id, frame.csrf))
    // Also after a problem: somebody else may have changed it.
    await reload()
    setBusy(undefined)
    if (!saved) return
    toast('good', 'The alert is marked as done.')
    // The button is gone, so the keyboard goes on from the list, or from the top if it was
    // the last one.
    afterShown(() => list.current ?? document.querySelector<HTMLElement>('main h1'))
  }

  return (
    <ul className="alerts" ref={list} tabIndex={-1}>
      {alerts.map((alert) => (
        <li key={alert.id}>
          <div>
            <h3>{alert.reason}</h3>
            <p>{alert.summary}</p>
            <p className="about">
              {!onLeadPage && <><Link href={`/dashboard/leads/${alert.lead_id}`}>{alert.name}</Link><Phone number={alert.phone} /></>}
              <span>{alert.time}</span>
            </p>
          </div>
          {alert.done
            ? <Badge tone="good">{`Done: ${alert.done}`}</Badge>
            : (
              <Button busy={busy === alert.id} onClick={() => done(alert.id)}>
                Mark as done<span className="visually-hidden">: {alert.reason}, {alert.name}</span>
              </Button>
            )}
        </li>
      ))}
    </ul>
  )
}

/** The lists of one page to choose from, such as Upcoming and Past. */
export function Lists({ label, lists }: { label: string; lists: { show: string; label: string; count: number }[] }) {
  const address = useAddress()
  const shown = new URLSearchParams(address.split('?')[1]).get('show') ?? ''
  return (
    <nav className="lists" aria-label={label}>
      {lists.map((list) => (
        <Link key={list.show} href={withFilters(address, { show: list.show })} aria-current={shown === list.show ? 'true' : undefined}>
          {list.label} <span className="muted">{list.count}</span>
        </Link>
      ))}
    </nav>
  )
}
