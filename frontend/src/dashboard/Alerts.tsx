import { Empty, Pages } from '../ui'
import type { AlertsData } from './data'
import { AlertList, Lists, ProjectFilter } from './parts'
import { go, useAddress, withPage } from './router'

export function Alerts({ data }: { data: AlertsData }) {
  const address = useAddress()
  const done = new URLSearchParams(address.split('?')[1]).get('show') === 'done'
  const { counts, alerts } = data
  return (
    <>
      <ProjectFilter projects={data.projects} />
      <Lists label="Alerts to show" lists={[
        { show: '', label: 'Open', count: counts.open },
        { show: 'done', label: 'Done', count: counts.done },
      ]} />
      {alerts.total > 0 ? <AlertList alerts={alerts.rows} />
        : done ? <Empty title="Nothing is done yet">An alert moves here when somebody marks it as done.</Empty>
        : <Empty title="Nothing needs your attention">An alert appears here when a buyer books a visit, wants a person or asks something the assistant can't answer.</Empty>}
      <Pages page={alerts.page} pages={alerts.pages} onPage={(page) => go(withPage(address, page))} />
    </>
  )
}
