import { Empty, Notice } from '../ui'
import { useDashboard } from './context'
import type { OverviewData } from './data'
import { AlertList, LeadTable, otherListText, Phone, ProjectFilter, VisitState, VisitWarning } from './parts'
import { Link, useAddress } from './router'

/** The most important things first: today's visits, open alerts and new leads. */
export function Overview({ data }: { data: OverviewData }) {
  const { frame } = useDashboard()
  const project = new URLSearchParams(useAddress().split('?')[1]).get('project')
  const chosen = data.projects.some(({ id }) => String(id) === project)
  const query = chosen ? `?project=${project}` : ''
  const { today, alerts, usage } = data
  return (
    <>
      <ProjectFilter projects={data.projects} />
      <div className="numbers">
        <Link href={`/dashboard/visits${query}`}><strong>{today.total}</strong> Visits today</Link>
        <Link href={`/dashboard/alerts${query}`}><strong>{alerts.total}</strong> Open alerts</Link>
        <Link href={`/dashboard/leads${query}`}><strong>{data.new_today}</strong> New leads today</Link>
        <Link href={`/dashboard/visits${query}`}><strong>{data.upcoming_visits}</strong> Upcoming visits</Link>
      </div>
      <VisitWarning count={data.visits_to_check} link />
      {data.other_list_visits > 0 && (
        <Notice title={`${data.other_list_visits} upcoming ${data.other_list_visits === 1 ? 'visit is for a project that is' : 'visits are for projects that are'} not in your current list.`}>
          {otherListText(frame.connected)} <Link href="/dashboard/visits?show=other">See the visits</Link>
        </Notice>
      )}
      {data.waiting + data.failed > 0 && (
        <Notice tone={data.failed > 0 ? 'bad' : 'attention'} title={`Not in the CRM yet: ${data.waiting} waiting, ${data.failed} failed.`}>
          They are saved here. Waiting ones are sent again automatically. {frame.owner && <a href="/dashboard/connection">See the details</a>}
        </Notice>
      )}
      {data.warnings.map((warning) => (
        <Notice key={warning} title={warning}>
          At a limit, open chats can go on, but new buyers see a contact form instead of the AI. Please ask the platform admin for a higher limit.
        </Notice>
      ))}
      <div className="two">
        <section>
          <div className="section-head"><h2>Today's visits</h2><Link href={`/dashboard/visits${query}`}>See all visits</Link></div>
          {today.total === 0 ? <p className="nothing">No visits today.</p> : (
            <ul className="today">
              {today.rows.map((visit) => (
                <li key={`${visit.lead_id} ${visit.starts_at} ${visit.unit}`}>
                  <strong className="time">{visit.time}</strong>
                  <div>
                    <p><Link className="name" href={`/dashboard/leads/${visit.lead_id}`}>{visit.name}</Link>{visit.past && <span className="muted"> (past)</span>}</p>
                    <p>{visit.project_name}, {visit.unit}</p>
                    <p><Phone number={visit.phone} /></p>
                    <VisitState visit={visit} />
                  </div>
                </li>
              ))}
            </ul>
          )}
          {today.total > today.rows.length && <p className="muted">And {today.total - today.rows.length} more today.</p>}
        </section>
        <section>
          <div className="section-head"><h2>Open alerts</h2><Link href={`/dashboard/alerts${query}`}>See all alerts</Link></div>
          {alerts.total === 0 ? <p className="nothing">Nothing needs your attention.</p> : <AlertList alerts={alerts.rows} />}
          {alerts.total > alerts.rows.length && <p className="muted">And {alerts.total - alerts.rows.length} more.</p>}
        </section>
      </div>
      <section>
        <div className="section-head"><h2>Latest leads</h2><Link href={`/dashboard/leads${query}`}>See all leads</Link></div>
        {data.leads.length === 0
          ? <Empty title="No leads yet">A lead appears here when a buyer sends their first message in the web chat.</Empty>
          : <LeadTable caption="Latest leads" leads={data.leads} />}
      </section>
      <p className="usage">
        Chat link: <a href={`/c/${frame.slug}`}>/c/{frame.slug}</a>. This month: {usage.leads} of {usage.monthly_leads} new chats and {usage.ai_calls} of {usage.monthly_ai_calls} AI requests.
      </p>
    </>
  )
}
