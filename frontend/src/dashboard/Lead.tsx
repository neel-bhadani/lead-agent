import type { ReactNode } from 'react'
import { Badge, Card } from '../ui'
import type { LeadData } from './data'
import { AlertList, LeadStatus, Phone, VisitState } from './parts'
import { cameFrom, Link } from './router'
import { SaleCard } from './SaleCard'

export function Lead({ data }: { data: LeadData }) {
  const { lead, visits, alerts, messages } = data
  const open = alerts.filter((alert) => !alert.done)
  const done = alerts.filter((alert) => alert.done)
  return (
    <>
      <div className="page-head lead-head card glass">
        <Link className="back" href={cameFrom('/dashboard/leads')}>Back to leads</Link>
        <h1 tabIndex={-1}>{lead.name}</h1>
        <LeadStatus status={lead.status} />
        {lead.demo && <Badge>Demo data</Badge>}
        <Phone number={lead.phone} />
        <Facts wants facts={[
          ['Type', lead.kind], ['Area', lead.area], ['BHK', lead.bhk], ['Budget', lead.budget],
          ['Projects', data.projects.join(', ') || '–'],
        ]} />
      </div>
      <div className="lead-grid">
        <Card title="Chat history">
          {messages.length === 0 ? <p className="muted">No messages yet.</p> : (
            <ol className="history">
              {messages.map((message, index) => (
                <li key={index} className={message.from_ai ? 'ai' : 'buyer'}>
                  <small><strong>{message.from_ai ? 'AI assistant' : 'Buyer'}</strong>, {message.time}</small>
                  <p>{message.text}</p>
                  {message.cards.map((card, index) => <small key={index}>{card}</small>)}
                </li>
              ))}
            </ol>
          )}
        </Card>
        <div className="lead-facts">
          {open.length > 0 && <Card title="Open alerts"><AlertList alerts={open} onLeadPage /></Card>}
          <Card title="Visits">
            {data.pending && <p><strong>Not booked, waiting for the buyer:</strong> {data.pending}</p>}
            {visits.length === 0 ? <p className="muted">No booked visits yet.</p> : (
              <ul className="rows">
                {visits.map((visit) => (
                  <li key={`${visit.starts_at} ${visit.unit}`}>
                    <p><strong>{visit.project_name}</strong>, {visit.unit}</p>
                    <p>{visit.date} at {visit.time}{visit.past && <span className="muted"> (past)</span>}</p>
                    <VisitState visit={visit} />
                    {(visit.problem || visit.not_booked) && <p>Please contact the buyer about this visit.</p>}
                  </li>
                ))}
              </ul>
            )}
          </Card>
          {data.answers.length > 0 && (
            <Card title="Your questions">
              <Facts long facts={data.answers.map(([question, answer]) => [question, answer ?? <span className="muted">Not answered yet</span>])} />
            </Card>
          )}
          <Card title="Contact">
            <Facts facts={[
              ['First seen', data.first_seen], ['Last message', lead.last_message], ['Campaign', lead.campaign],
              ...(data.latest_campaign ? [['Came back from', data.latest_campaign] as Fact] : []),
            ]} />
          </Card>
          {done.length > 0 && <Card title="Alerts that are done"><AlertList alerts={done} onLeadPage /></Card>}
        </div>
      </div>
      <SaleCard lead={lead.id} sale={data.sale} />
    </>
  )
}

type Fact = [name: string, value: ReactNode]
function Facts({ facts, long = false, wants = false }: { facts: Fact[]; long?: boolean; wants?: boolean }) {
  return <dl className={`facts${long ? ' long' : ''}${wants ? ' wants' : ''}`}>{facts.map(([name, value]) => <div key={name}><dt>{name}</dt><dd>{value}</dd></div>)}</dl>
}
