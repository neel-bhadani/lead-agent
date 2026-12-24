import { useEffect, useLayoutEffect, useSyncExternalStore, type AnchorHTMLAttributes, type MouseEvent } from 'react'
import { isDashboard } from '../addresses'

/** Moves between the React pages of the dashboard without loading everything again. The
 *  address has the filters and the page number, so refresh, back and shared links work. */

/** Saved by the browser with each step of its history, also after a refresh. */
type Step = { key: string; back?: string }

const listeners = new Set<() => void>()
const tell = () => listeners.forEach((listener) => listener())
const step = () => history.state as Step | null
const newKey = () => Math.random().toString(36).slice(2)
const current = () => location.pathname + location.search

function subscribe(listener: () => void) {
  listeners.add(listener)
  window.addEventListener('popstate', listener)
  return () => {
    listeners.delete(listener)
    window.removeEventListener('popstate', listener)
  }
}

export function go(address: string) {
  history.pushState({ key: newKey(), back: current() } satisfies Step, '', address)
  window.scrollTo(0, 0)
  tell()
}

/** Changes the address of this step, for example while somebody types a search. */
export function replace(address: string) {
  history.replaceState({ ...step(), key: step()?.key ?? newKey() } satisfies Step, '', address)
  tell()
}

/** The address now, such as "/dashboard/leads?status=new". */
export const useAddress = () => useSyncExternalStore(subscribe, current)

/** Where this page was opened from, if that was a page that starts with `path`. */
export function cameFrom(path: string) {
  const back = step()?.back
  return back?.split('?')[0] === path ? back : path
}

/** A real link: it can be opened in a new tab, and old pages just load. */
export function Link({ href, onClick, ...rest }: AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }) {
  const click = (event: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(event)
    const plain = event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey
    if (!plain || event.defaultPrevented || !isDashboard(href.split('?')[0]!)) return
    event.preventDefault()
    go(href)
  }
  return <a {...rest} href={href} onClick={click} />
}

/** Goes back to the old scroll position after a refresh and with the Back button. That
 *  has to wait until the list is there. */
export function useScroll(ready: boolean) {
  const address = useAddress()
  useEffect(() => {
    if (!step()?.key) replace(current())
    history.scrollRestoration = 'manual'
  }, [])
  useLayoutEffect(() => {
    if (!ready) return
    const name = `scroll ${step()?.key}`
    window.scrollTo(0, Number(sessionStorage.getItem(name) ?? 0))
    const save = () => sessionStorage.setItem(name, String(Math.round(window.scrollY)))
    window.addEventListener('scroll', save, { passive: true })
    return () => window.removeEventListener('scroll', save)
    // Not for every address: typing a search must not move the page.
  }, [ready, address.split('?')[0], step()?.key])
}

/** The same address with other filters. An empty value takes one away, and every change
 *  starts at the first page again. */
export function withFilters(address: string, changes: Record<string, string>) {
  const [path, query] = address.split('?')
  const all = new URLSearchParams(query)
  all.delete('page')
  for (const [name, value] of Object.entries(changes)) {
    if (value) all.set(name, value)
    else all.delete(name)
  }
  const text = all.toString()
  return text ? `${path}?${text}` : path!
}

export function withPage(address: string, page: number) {
  const first = withFilters(address, {})
  return page <= 1 ? first : `${first}${first.includes('?') ? '&' : '?'}page=${page}`
}
