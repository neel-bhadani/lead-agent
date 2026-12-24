import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, expect, test } from 'vitest'
import Dashboard from '../dashboard/Dashboard'
import { frame, leadData, LOGGED_OUT, serve, type Sent } from './server'

const SALE = '/api/dashboard/leads/7/sale'
const SOLD = { id: 3, text: 'Demo Green Heights (2 BHK Flat) on 22 Dec 2026', marked: 'Marked as sold by Fake Owner', undone: '' }

beforeEach(() => history.replaceState(null, '', '/dashboard/leads/7'))

const posts = (sent: Sent[]) => sent.filter(({ method }) => method === 'POST')

async function fillIn() {
  await userEvent.selectOptions(await screen.findByLabelText('Project and unit type'), '11')
  await userEvent.type(screen.getByLabelText('Sale price in lakh rupees'), '88.45')
}

test('a sale is saved only after the answer about the units left, and can be undone', async () => {
  let sold = false
  const sent = serve(({ method, path, body }) => {
    if (method === 'GET') return { body: { frame: frame(), page: leadData({ current: sold ? SOLD : null }) } }
    if (path === `${SALE}/undo`) { sold = false; return { body: { undone: true } } }
    if (!(body as { reduce?: string }).reduce) return { body: { question: { name: 'Demo Green Heights, 2 BHK Flat', before: 4, after: 3 } } }
    sold = true
    return { body: { saved: true } }
  })
  render(<Dashboard />)
  await fillIn()
  await userEvent.click(screen.getByRole('button', { name: 'Mark as sold' }))
  await screen.findByRole('dialog', { name: 'Reduce units left from 4 to 3?' })
  expect(screen.queryByText(`Sold: ${SOLD.text}`)).toBeNull()

  await userEvent.click(screen.getByRole('button', { name: 'Yes, reduce it' }))
  expect(await screen.findByText(`Sold: ${SOLD.text}`)).toBeTruthy()
  const form = { unit: '11', sold_on: '2026-12-22', price_lakh: '88.45' }
  expect(posts(sent)).toEqual([
    { method: 'POST', path: SALE, csrf: 'the-token', body: form },
    { method: 'POST', path: SALE, csrf: 'the-token', body: { ...form, reduce: 'yes' } },
  ])

  await userEvent.click(screen.getByRole('button', { name: 'Undo this sale' }))
  // The form is empty again: the sold one is not suggested for the next sale.
  expect((await screen.findByLabelText<HTMLSelectElement>('Project and unit type')).value).toBe('')
  expect(posts(sent).at(-1)).toMatchObject({ path: `${SALE}/undo`, csrf: 'the-token', body: { sale: 3 } })
})

test('Cancel saves nothing and keeps the form', async () => {
  const sent = serve(({ method }) => (method === 'GET'
    ? { body: { frame: frame(), page: leadData() } }
    : { body: { question: { name: 'Demo', before: 1, after: 0 } } }))
  render(<Dashboard />)
  await fillIn()
  await userEvent.click(screen.getByRole('button', { name: 'Mark as sold' }))
  await userEvent.click(await screen.findByRole('button', { name: 'Cancel' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(posts(sent)).toHaveLength(1)
  expect(screen.getByLabelText<HTMLInputElement>('Sale price in lakh rupees').value).toBe('88.45')
})

test('a mistake is shown in the form', async () => {
  serve(({ method }) => (method === 'GET'
    ? { body: { frame: frame(), page: leadData() } }
    : { status: 422, body: { error: 'This lead is already marked as sold.' } }))
  render(<Dashboard />)
  await fillIn()
  await userEvent.click(screen.getByRole('button', { name: 'Mark as sold' }))
  expect(await screen.findByText('This lead is already marked as sold.')).toBeTruthy()
})

test('half-typed text survives a refresh and the end of the session', async () => {
  let loggedIn = true
  serve(({ method }) => (loggedIn && method === 'GET' ? { body: { frame: frame(), page: leadData() } } : LOGGED_OUT))
  const { unmount } = render(<Dashboard />)
  await fillIn()
  loggedIn = false
  await userEvent.click(screen.getByRole('button', { name: 'Mark as sold' }))
  expect(await screen.findByRole('heading', { name: 'Log in' })).toBeTruthy()
  expect(screen.queryByText('Fake Buyer 7')).toBeNull()
  unmount()
  loggedIn = true
  render(<Dashboard />)
  expect((await screen.findByLabelText<HTMLInputElement>('Sale price in lakh rupees')).value).toBe('88.45')
  expect(screen.getByLabelText<HTMLSelectElement>('Project and unit type').value).toBe('11')
})
