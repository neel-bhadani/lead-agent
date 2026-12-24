/** All basic components on one page, for developers. Not part of the build. */
import { StrictMode, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Badge, Button, Card, Checkbox, Dialog, Empty, ErrorState, Input, Loading, Menu, Notice, Progress, Select, Switch, Table, Tabs, Toasts, useToast } from './ui'
import './theme/fonts.css'
import './theme/tokens.css'
import './theme/base.css'
import './ui/ui.css'

const ROWS = [
  { name: 'Test Buyer 1', area: 'Baner', status: 'Visit booked', tone: 'good', visits: 2 },
  { name: 'Test Buyer 2', area: 'Wakad', status: 'Needs attention', tone: 'attention', visits: 0 },
  { name: 'Test Buyer 3', area: 'Kothrud', status: 'Refused', tone: 'bad', visits: 1 },
  { name: 'Test Buyer 4', area: 'Baner', status: 'New', tone: 'neutral', visits: 0 },
] as const

function Components() {
  const [open, setOpen] = useState(false)
  const toast = useToast()
  const buttons = { display: 'flex', flexWrap: 'wrap', gap: 12 } as const
  return (
    <main style={{ display: 'grid', gap: 24, maxWidth: 900, margin: '0 auto', padding: 24 }}>
      <h1>Components</h1>
      <Card title="Buttons">
        <div style={buttons}>
          <Button look="main">Save</Button>
          <Button>Edit</Button>
          <Button disabled>Not now</Button>
          <Button look="danger" onClick={() => setOpen(true)}>Switch off</Button>
          <Button look="main" busy>Saving</Button>
          <Menu label="More" items={[
            { label: 'Show good news', onSelect: () => toast('good', 'The settings are saved.') },
            { label: 'Show a problem', onSelect: () => toast('bad', 'The settings could not be saved.') },
          ]} />
        </div>
      </Card>
      <Card title="Inputs">
        <div style={{ display: 'grid', gap: 18 }}>
          <Input label="Name" hint="As buyers know it" />
          <Input label="Mobile number" defaultValue="98" error="Please type a 10-digit mobile number." />
        </div>
      </Card>
      <Card title="Choices">
        <div style={{ display: 'grid', gap: 16 }}>
          <Select label="Area"><option>Baner</option><option>Wakad</option></Select>
          <Checkbox label="Buyers can search" defaultChecked />
          <Switch label="In use" />
          <Tabs label="Alerts" tabs={[{ href: '#open', label: 'Open', count: 3, current: true }, { href: '#done', label: 'Done', count: 8, current: false }]} />
          <Progress label="New chats" value={40} max={200} />
        </div>
      </Card>
      <Notice title="1 upcoming visit is for something that is sold out.">Please contact the buyer.</Notice>
      <Card>
        <Table caption="Leads" rows={[...ROWS]} rowKey={(row) => row.name} columns={[
          { label: 'Name', cell: (row) => row.name },
          { label: 'Area', cell: (row) => row.area },
          { label: 'Status', cell: (row) => <Badge tone={row.tone}>{row.status}</Badge> },
          { label: 'Visits', cell: (row) => row.visits, number: true },
        ]} />
      </Card>
      <Card><Loading>Loading leads</Loading></Card>
      <Card><Empty title="No leads yet" action={<Button>Copy the chat link</Button>}>Share your chat link, and buyers who write to you appear here.</Empty></Card>
      <Card><ErrorState onRetry={() => toast('bad', 'It still does not work.')}>There is no connection. Please check your internet and try again.</ErrorState></Card>
      <Dialog open={open} title="Switch off the chat link?" onClose={() => setOpen(false)} buttons={<>
        <Button onClick={() => setOpen(false)}>Keep it on</Button>
        <Button look="danger" onClick={() => { setOpen(false); toast('good', 'The chat link is off.') }}>Switch off</Button>
      </>}>
        <p>New buyers then see a message that the chat is closed.</p>
      </Dialog>
    </main>
  )
}

createRoot(document.getElementById('root')!).render(<StrictMode><Toasts><Components /></Toasts></StrictMode>)
