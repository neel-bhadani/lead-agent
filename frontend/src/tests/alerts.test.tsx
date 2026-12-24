import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, expect, test } from 'vitest'
import Dashboard from '../dashboard/Dashboard'
import { alertRow, frame, serve } from './server'

beforeEach(() => history.replaceState(null, '', '/dashboard/alerts'))

const page = (ids: number[]) => ({
  projects: [], counts: { open: ids.length, done: 0 },
  alerts: { rows: ids.map((id) => alertRow(id)), total: ids.length, page: 1, pages: 1 },
})

test('an alert that is marked as done goes away and the count changes', async () => {
  let open = [1, 2]
  const sent = serve(({ method }) => {
    if (method === 'POST') { open = [2]; return { body: { done: true } } }
    return { body: { frame: frame({ open_alerts: open.length }), page: page(open) } }
  })
  render(<Dashboard />)
  await screen.findByText('Summary 1')
  expect(screen.getByRole('link', { name: 'Alerts 2 open' })).toBeTruthy()
  await userEvent.click(screen.getAllByRole('button', { name: /^Mark as done/ })[0]!)
  await waitFor(() => expect(screen.queryByText('Summary 1')).toBeNull())
  expect(screen.getByText('Summary 2')).toBeTruthy()
  expect(screen.getByRole('link', { name: 'Alerts 1 open' })).toBeTruthy()
  // Not lost with the button, so the keyboard can go on.
  await waitFor(() => expect(document.activeElement).toBe(screen.getByText('Summary 2').closest('ul')))
  expect(sent.find(({ method }) => method === 'POST')).toMatchObject({ path: '/api/dashboard/alerts/1/done', csrf: 'the-token' })
})

test('if it was not saved, the alert stays and the reason is shown', async () => {
  serve(({ method }) => (method === 'POST'
    ? { status: 500, body: { error: 'Sorry, this is not working right now.' } }
    : { body: { frame: frame(), page: page([1]) } }))
  render(<Dashboard />)
  await userEvent.click(await screen.findByRole('button', { name: /^Mark as done/ }))
  expect(await screen.findByText('Sorry, this is not working right now.')).toBeTruthy()
  expect(screen.getByText('Summary 1')).toBeTruthy()
  expect(screen.queryByText('The alert is marked as done.')).toBeNull()
})
