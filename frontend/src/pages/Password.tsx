import { useCallback, useEffect, useState, type SyntheticEvent } from 'react'
import { ApiError, asApiError, changePassword, getSession, logOut, type Session } from '../api'
import { Button, ErrorState, Input, Loading } from '../ui'
import { AccountPage, FormError } from './AccountPage'
import Login from './Login'

export default function Password() {
  const [session, setSession] = useState<Session>()
  const [problem, setProblem] = useState<ApiError>()

  const load = useCallback(() => {
    setProblem(undefined)
    getSession().then(setSession, (error) => setProblem(asApiError(error)))
  }, [])
  useEffect(load, [load])

  if (problem?.status === 401) return <Login />
  return (
    <AccountPage title="Choose a password">
      {session ? <PasswordForm session={session} />
        : problem ? <ErrorState onRetry={load}>{problem.message}</ErrorState>
        : <Loading />}
    </AccountPage>
  )
}

function PasswordForm({ session }: { session: Session }) {
  const [error, setError] = useState<ApiError>()
  const [busy, setBusy] = useState(false)
  const { must_change, email, csrf, home } = session

  async function run(request: Promise<{ next: string }>, form?: HTMLFormElement) {
    setBusy(true)
    setError(undefined)
    try {
      const { next } = await request
      location.assign(next)
    } catch (problem) {
      const error = asApiError(problem)
      setError(error)
      setBusy(false)
      const input = form?.elements.namedItem(error.field)
      if (input instanceof HTMLInputElement) input.focus()
    }
  }

  function submit(event: SyntheticEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    const form = event.currentTarget
    const value = (name: string) => String(new FormData(form).get(name))
    run(changePassword({ old: value('old'), new: value('new'), again: value('again') }, csrf), form)
  }

  const errorOf = (field: string) => (error?.field === field ? error.message : undefined)
  const password = { type: 'password', maxLength: 200, required: true }
  return (
    <>
      <h1>Choose a new password</h1>
      <p>
        {must_change
          ? 'You logged in with a starting password. Please choose your own, so that only you know it.'
          : 'You will be logged out on your other devices.'}
      </p>
      <form onSubmit={submit} method="post">
        <FormError>{error && !error.field ? error.message : ''}</FormError>
        {/* Password managers save the new password for this address. */}
        <input type="text" name="email" value={email} autoComplete="username" readOnly hidden />
        <Input {...password} label={must_change ? 'Starting password' : 'Old password'} name="old" autoComplete="current-password" error={errorOf('old')} autoFocus />
        <Input {...password} label="New password" name="new" autoComplete="new-password" minLength={12} hint="At least 12 characters. A few words together work well." error={errorOf('new')} />
        <Input {...password} label="New password again" name="again" autoComplete="new-password" minLength={12} error={errorOf('again')} />
        <Button look="main" type="submit" wide busy={busy}>Save password</Button>
      </form>
      <div className="account-more">
        {!must_change && <a href={home}>Back without a change</a>}
        <Button onClick={() => !busy && run(logOut(csrf))}>Log out</Button>
      </div>
    </>
  )
}
