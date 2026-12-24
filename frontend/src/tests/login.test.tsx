import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { browser } from '../addresses'
import Dashboard from '../dashboard/Dashboard'
import Login from '../pages/Login'
import { LOGGED_OUT, serve } from './server'

async function logIn() {
  await userEvent.type(await screen.findByLabelText('Email'), 'owner@example.com')
  await userEvent.type(screen.getByLabelText('Password'), 'fake password')
  await userEvent.click(screen.getByRole('button', { name: 'Log in' }))
}

test('a login opens the page that Rust chooses', async () => {
  const open = vi.spyOn(browser, 'open').mockImplementation(() => {})
  const sent = serve(() => ({ body: { next: '/dashboard' } }))
  render(<Login />)
  await logIn()
  expect(sent[0]).toMatchObject({ method: 'POST', path: '/api/login', body: { email: 'owner@example.com', password: 'fake password' } })
  expect(open).toHaveBeenCalledWith('/dashboard')
  // Nothing about the login is saved where a script can read it.
  expect(sessionStorage.length + localStorage.length).toBe(0)
})

test('a wrong password shows the reason and empties only the password', async () => {
  const open = vi.spyOn(browser, 'open').mockImplementation(() => {})
  serve(() => ({ status: 401, body: { error: 'Wrong email or password.' } }))
  render(<Login />)
  await logIn()
  expect(await screen.findByText('Wrong email or password.')).toBeTruthy()
  expect(screen.getByLabelText<HTMLInputElement>('Email').value).toBe('owner@example.com')
  expect(screen.getByLabelText<HTMLInputElement>('Password').value).toBe('')
  expect(document.activeElement).toBe(screen.getByLabelText('Password'))
  expect(open).not.toHaveBeenCalled()
})

test('after the session ends, a login goes back to the same page and filters', async () => {
  const open = vi.spyOn(browser, 'open').mockImplementation(() => {})
  history.replaceState(null, '', '/dashboard/leads?status=new&page=2')
  serve(({ path }) => (path === '/api/login' ? { body: { next: '/dashboard' } } : LOGGED_OUT))
  render(<Dashboard />)
  await logIn()
  expect(open).toHaveBeenCalledWith('/dashboard/leads?status=new&page=2')
})

test('a login never skips a page that must come first', async () => {
  const open = vi.spyOn(browser, 'open').mockImplementation(() => {})
  serve(() => ({ body: { next: '/password' } }))
  history.replaceState(null, '', '/dashboard/leads')
  render(<Login />)
  await logIn()
  expect(open).toHaveBeenLastCalledWith('/password')
})

test('an address in the link is never used after a login', async () => {
  const open = vi.spyOn(browser, 'open').mockImplementation(() => {})
  serve(() => ({ body: { next: '/dashboard' } }))
  history.replaceState(null, '', '/login?next=https://example.com')
  render(<Login />)
  await logIn()
  expect(open).toHaveBeenCalledWith('/dashboard')
})
