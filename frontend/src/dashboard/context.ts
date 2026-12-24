import { createContext, useContext, useState } from 'react'
import type { Frame } from './data'

type Dashboard = {
  frame: Frame
  /** Loads the page and the alert count again. */
  reload: () => Promise<void>
  /** Sends a change. A problem is shown as a message and gives undefined. If the login has
   *  ended, the login page comes first. */
  send: <T>(request: Promise<T>) => Promise<T | undefined>
}

export const DashboardContext = createContext<Dashboard | null>(null)
export const useDashboard = () => useContext(DashboardContext)!

/** Text that is not sent yet. It survives a refresh and a new login in this tab. It is
 *  removed when it was sent, when the person logs out and when the tab is closed. */
export function useDraft<T extends object>(name: string, empty: T) {
  const { frame } = useDashboard()
  const key = `draft ${frame.slug} ${frame.user} ${name}`
  const [value, setValue] = useState<T>(() => {
    try {
      return { ...empty, ...JSON.parse(sessionStorage.getItem(key) ?? '{}') }
    } catch {
      return empty
    }
  })
  const change = (changes: Partial<T>) => {
    const next = { ...value, ...changes }
    sessionStorage.setItem(key, JSON.stringify(next))
    setValue(next)
  }
  const clear = () => {
    sessionStorage.removeItem(key)
    setValue(empty)
  }
  return { value, change, clear }
}
