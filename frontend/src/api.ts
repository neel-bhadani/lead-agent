/** The JSON API in src/api.rs. The login is an HttpOnly cookie that the browser sends by
 *  itself. No script can read it, and nothing about it is saved here. */

export type Session = {
  email: string
  role: 'staff' | 'owner' | 'admin'
  must_change: boolean
  home: string
  /** Needed for every request that changes something. */
  csrf: string
}

export class ApiError extends Error {
  constructor(
    message: string,
    /** 0 if there was no answer. */
    readonly status: number,
    /** The input that is wrong, or "". */
    readonly field = '',
    /** `next` is another page that must be opened first, such as /password. `frame` is the
     *  dashboard's menu for a page that doesn't exist. */
    readonly more: { next?: string; frame?: unknown } = {},
  ) {
    super(message)
  }
}

export async function request<T>(path: string, options?: RequestInit): Promise<T> {
  let response: Response
  try {
    response = await fetch(path, options)
  } catch {
    throw new ApiError('There is no connection. Please check your internet and try again.', 0)
  }
  // A proxy may send an error page that is not JSON.
  const body = await response.json().catch(() => ({}))
  if (response.ok) return body
  const message = body.error ?? 'Sorry, this is not working right now. Please try again.'
  throw new ApiError(message, response.status, body.field, body)
}

export const post = <T = { next: string }>(path: string, body: object, csrf = '') =>
  request<T>(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf },
    body: JSON.stringify(body),
  })

export const getSession = () => request<Session>('/api/session')
export const logIn = (email: string, password: string) => post('/api/login', { email, password })
export const logOut = (csrf: string) => post('/api/logout', {}, csrf)
export const changePassword = (form: { old: string; new: string; again: string }, csrf: string) =>
  post('/api/password', form, csrf)

export const asApiError = (error: unknown) =>
  error instanceof ApiError ? error : new ApiError('Something went wrong. Please try again.', 0)
