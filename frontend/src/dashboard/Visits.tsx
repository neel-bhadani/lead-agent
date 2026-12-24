import { Empty, Pages } from '../ui'
import { useDashboard } from './context'
import type { VisitsData } from './data'
import { Lists, otherListText, ProjectFilter, VisitTable, VisitWarning } from './parts'
import { go, useAddress, withPage } from './router'

export function Visits({ data }: { data: VisitsData }) {
  const { frame } = useDashboard()
  const address = useAddress()
  const show = new URLSearchParams(address.split('?')[1]).get('show') ?? ''
  const { counts, visits } = data
  const lists = [{ show: '', label: 'Upcoming', count: counts.upcoming }]
  if (counts.other > 0 || show === 'other') lists.push({ show: 'other', label: 'Not in your current list', count: counts.other })
  lists.push({ show: 'past', label: 'Past', count: counts.past })
  const caption = show === 'past' ? 'Past visits, the latest first'
    : show === 'other' ? 'Upcoming, for projects that are not in your current list' : 'Upcoming visits'
  return (
    <>
      <ProjectFilter projects={data.projects} />
      <VisitWarning count={data.visits_to_check} />
      <Lists label="Visits to show" lists={lists} />
      {show === 'other' && <p className="muted">{otherListText(frame.connected)}</p>}
      {visits.total === 0
        ? show === 'past' ? <Empty title="No past visits">Visits move here when their time is over.</Empty>
          : show === 'other' ? <Empty title="No such visits">Every upcoming visit is for a project in your current list.</Empty>
          : <Empty title="No upcoming visits">A visit appears here after a buyer confirms it in the chat.</Empty>
        : <VisitTable caption={caption} visits={visits.rows} />}
      <Pages page={visits.page} pages={visits.pages} onPage={(page) => go(withPage(address, page))} />
    </>
  )
}
