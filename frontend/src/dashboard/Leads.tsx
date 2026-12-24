import { Button, Card, Empty, Input, Pages, Select } from '../ui'
import type { LeadsData } from './data'
import { LeadTable } from './parts'
import { go, replace, useAddress, withFilters, withPage } from './router'

const FILTERS = ['q', 'project', 'status', 'area', 'bhk']

/** The search and filters are in the address and Rust applies them, so nothing is lost with
 *  a refresh and only one page of leads is sent. */
export function Leads({ data, exact }: { data: LeadsData; exact: boolean }) {
  const address = useAddress()
  const query = new URLSearchParams(address.split('?')[1])
  const value = (name: string) => query.get(name) ?? ''
  const choose = (name: string) => ({
    value: value(name),
    onChange: (event: { target: { value: string } }) => go(withFilters(address, { [name]: event.target.value })),
  })
  const { rows, total, page, pages } = data.leads
  const filtered = FILTERS.some((name) => value(name).trim())
  const first = (page - 1) * 25 + 1
  return (
    <Card>
      <form className="filters" role="search" onSubmit={(event) => event.preventDefault()}>
        <Input label="Search" type="search" placeholder="Name, phone or area" maxLength={100} autoComplete="off"
          value={value('q')} onChange={(event) => replace(withFilters(address, { q: event.target.value }))} />
        <Select label="Project" {...choose('project')}>
          <option value="">All</option>
          {data.projects.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
        </Select>
        <Select label="Status" {...choose('status')}>
          <option value="">All</option>
          {data.statuses.map(({ key, label }) => <option key={key} value={key}>{label}</option>)}
        </Select>
        <Select label="Area" {...choose('area')}>
          <option value="">All</option>
          {/* A chosen one stays in the list, also if the project has no such lead. */}
          {[...new Set([...data.areas, value('area')])].filter(Boolean).map((area) => <option key={area}>{area}</option>)}
        </Select>
        <Select label="BHK" {...choose('bhk')}>
          <option value="">All</option>
          {[...new Set([...data.bhks, value('bhk')])].filter(Boolean).map((bhk) => <option key={bhk}>{bhk}</option>)}
        </Select>
        {filtered && <Button onClick={() => go('/dashboard/leads')}>Clear</Button>}
      </form>
      <p className="muted showing" role="status">
        {!exact ? 'Searching' : total === 0 ? '' : `Showing ${first} to ${first + rows.length - 1} of ${total} ${filtered ? `matching leads (${data.all} in all)` : 'leads'}`}
      </p>
      {data.all === 0 ? <Empty title="No leads yet">A lead appears here when a buyer sends their first message in the web chat.</Empty>
        : total === 0 ? (
          <Empty title="No leads match" action={<Button onClick={() => go('/dashboard/leads')}>Clear the filters</Button>}>
            {`Try a shorter search or clear the filters to see all ${data.all} leads.`}
          </Empty>
        ) : (
          <>
            <LeadTable caption="Leads, the newest first" leads={rows} />
            <Pages page={page} pages={pages} onPage={(page) => go(withPage(address, page))} />
          </>
        )}
    </Card>
  )
}
