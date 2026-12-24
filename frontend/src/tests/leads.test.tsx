import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, expect, test } from 'vitest'
import Dashboard from '../dashboard/Dashboard'
import { frame, leadRow, leadsData, serve, type Sent } from './server'

beforeEach(() => history.replaceState(null, '', '/dashboard/leads'))

const asked = (sent: Sent[]) => sent.map(({ path }) => path.replace('/api/dashboard', ''))

test('the list shows each lead with its status in words', async () => {
  const attention = { key: 'attention', label: 'Needs attention' } as const
  const rows = [leadRow(1, { status: attention }), leadRow(2, { phone: null, name: '<b>Fake</b>' })]
  serve(() => ({ body: { frame: frame(), page: leadsData(rows, { total: 1000, pages: 40 }) } }))
  render(<Dashboard />)
  const row = (await screen.findByRole('link', { name: 'Fake Buyer 1' })).closest('tr')!
  expect(within(row).getByText('Needs attention')).toBeTruthy()
  expect(within(row).getByRole('link', { name: '+919800000001' }).getAttribute('href')).toBe('tel:+919800000001')
  // Text from a buyer stays text.
  expect(screen.getByRole('link', { name: '<b>Fake</b>' })).toBeTruthy()
  expect(screen.getByText('Showing 1 to 2 of 1000 leads')).toBeTruthy()
  expect(screen.getByText('Page 1 of 40')).toBeTruthy()
})

test('search, filters and pages are in the address and Rust does the work', async () => {
  const sent = serve(({ path }) => {
    const page = Number(new URLSearchParams(path.split('?')[1]).get('page') ?? 1)
    return { body: { frame: frame(), page: leadsData([leadRow(page)], { total: 60, page, pages: 3 }) } }
  })
  render(<Dashboard />)
  await userEvent.click(await screen.findByRole('button', { name: 'Next' }))
  await screen.findByText('Page 2 of 3')
  expect(location.search).toBe('?page=2')

  // A filter starts at the first page again.
  await userEvent.selectOptions(screen.getByLabelText('Status'), 'new')
  expect(location.search).toBe('?status=new')
  await screen.findByText('Page 1 of 3')

  const before = sent.length
  await userEvent.type(screen.getByLabelText('Search'), 'asha')
  expect(location.search).toBe('?status=new&q=asha')
  await waitFor(() => expect(asked(sent).at(-1)).toBe('/leads?status=new&q=asha'))
  expect(sent.length).toBe(before + 1) // not one for each letter

  await userEvent.click(screen.getByRole('button', { name: 'Clear' }))
  expect(location.search).toBe('')
})

test('a refresh keeps the search and the filters', async () => {
  history.replaceState(null, '', '/dashboard/leads?q=half+typ&status=new')
  const sent = serve(() => ({ body: { frame: frame(), page: leadsData([]) } }))
  render(<Dashboard />)
  expect((await screen.findByLabelText<HTMLInputElement>('Search')).value).toBe('half typ')
  expect(screen.getByLabelText<HTMLSelectElement>('Status').value).toBe('new')
  expect(asked(sent)).toEqual(['/leads?q=half+typ&status=new'])
  expect(screen.getByRole('heading', { name: 'No leads match' })).toBeTruthy()
})

test('a problem is shown with a way to try again', async () => {
  let works = false
  serve(() => (works
    ? { body: { frame: frame(), page: leadsData([leadRow(1)]) } }
    : { status: 500, body: { error: 'Sorry, this is not working right now.' } }))
  render(<Dashboard />)
  expect(await screen.findByText('Sorry, this is not working right now.')).toBeTruthy()
  works = true
  await userEvent.click(screen.getByRole('button', { name: 'Try again' }))
  expect(await screen.findByRole('link', { name: 'Fake Buyer 1' })).toBeTruthy()
})

test('a lead that this person may not see is Not found, with the menu', async () => {
  history.replaceState(null, '', '/dashboard/leads/99')
  serve(() => ({ status: 404, body: { error: "This doesn't exist, or you can't see it.", frame: frame() } }))
  render(<Dashboard />)
  expect(await screen.findByRole('heading', { name: 'Not found' })).toBeTruthy()
  expect(screen.getByRole('link', { name: 'Leads' })).toBeTruthy()
})

test('the menu has the owner pages only for an owner', async () => {
  let owner = false
  serve(() => ({ body: { frame: frame({ owner }), page: leadsData([]) } }))
  const { unmount } = render(<Dashboard />)
  await screen.findByRole('link', { name: 'Projects' })
  expect(screen.queryByRole('link', { name: 'Settings' })).toBeNull()
  unmount()
  owner = true
  render(<Dashboard />)
  await waitFor(() => expect(screen.getByRole('link', { name: 'Settings' }).getAttribute('href')).toBe('/dashboard/settings'))
})
