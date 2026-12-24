import { useRef, useState, type SyntheticEvent } from 'react'
import { browser, placeAfterLogin } from '../addresses'
import { asApiError, logIn } from '../api'
import { Button, Input } from '../ui'
import { AccountPage, FormError } from './AccountPage'

export default function Login() {
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const password = useRef<HTMLInputElement>(null)

  async function submit(event: SyntheticEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    const form = new FormData(event.currentTarget)
    setBusy(true)
    setError('')
    try {
      const { next } = await logIn(String(form.get('email')), String(form.get('password')))
      browser.open(placeAfterLogin(next)) // stays busy until the next page opens
    } catch (problem) {
      setError(asApiError(problem).message)
      setBusy(false)
      password.current!.value = ''
      password.current!.focus()
    }
  }

  return (
    <AccountPage title="Log in">
      <h1>Log in</h1>
      <p>For builders and their sales teams</p>
      {/* "post" only for safety: whatever goes wrong, a password never gets into an address. */}
      <form onSubmit={submit} method="post">
        <FormError>{error}</FormError>
        <Input label="Email" name="email" type="email" maxLength={200} autoComplete="username" required autoFocus />
        <Input label="Password" name="password" type="password" maxLength={200} autoComplete="current-password" required ref={password} />
        <Button look="main" type="submit" wide busy={busy}>{busy ? 'Logging in' : 'Log in'}</Button>
      </form>
    </AccountPage>
  )
}
