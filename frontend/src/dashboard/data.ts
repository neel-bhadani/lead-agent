import { useCallback, useEffect, useRef, useState } from 'react'
import { asApiError, post, request, type ApiError } from '../api'

/** What src/dashboard_api.rs sends. Rust has already left out what this person may not see. */

export type Frame = {
  brand: string
  initial: string
  csrf: string
  open_alerts: number
  connected: boolean
  user: string
  owner: boolean
  slug: string
  switched_off: boolean
}
export type Choice = { id: number; name: string }
export type Paged<Row> = { rows: Row[]; total: number; page: number; pages: number }
export type Status = { key: 'attention' | 'sold' | 'booked' | 'interested' | 'new'; label: string }

export type LeadRow = {
  id: number
  name: string
  phone: string | null
  kind: string
  area: string
  bhk: string
  budget: string
  status: Status
  last_message: string
  campaign: string
  demo: boolean
}
export type VisitRow = {
  lead_id: number
  name: string
  phone: string | null
  project_name: string
  unit: string
  starts_at: string
  date: string
  time: string
  past: boolean
  problem: string | null
  other_list: string | null
  not_booked: string | null
  refused: boolean
}
export type AlertRow = {
  id: number
  lead_id: number
  name: string
  phone: string | null
  reason: string
  summary: string
  time: string
  done: string | null
}

export type OverviewData = {
  projects: Choice[]
  today: { rows: VisitRow[]; total: number }
  alerts: { rows: AlertRow[]; total: number }
  leads: LeadRow[]
  new_today: number
  upcoming_visits: number
  visits_to_check: number
  other_list_visits: number
  waiting: number
  failed: number
  usage: { leads: number; monthly_leads: number; ai_calls: number; monthly_ai_calls: number }
  warnings: string[]
}
export type LeadsData = {
  projects: Choice[]
  statuses: Status[]
  areas: string[]
  bhks: string[]
  /** Without the search and filters. */
  all: number
  leads: Paged<LeadRow>
}
export type VisitsData = {
  projects: Choice[]
  visits_to_check: number
  counts: { upcoming: number; other: number; past: number }
  visits: Paged<VisitRow>
}
export type AlertsData = {
  projects: Choice[]
  counts: { open: number; done: number }
  alerts: Paged<AlertRow>
}
export type Sale = { id: number; text: string; marked: string; undone: string }
export type LeadData = {
  lead: LeadRow
  projects: string[]
  latest_campaign: string | null
  first_seen: string
  answers: [question: string, answer: string | null][]
  pending: string | null
  visits: VisitRow[]
  alerts: AlertRow[]
  messages: { from_ai: boolean; text: string; time: string; cards: string[] }[]
  sale: {
    current: Sale | null
    undone: Sale[]
    elsewhere: boolean
    projects: { name: string; units: { id: number; name: string }[] }[]
    today: string
  }
}

export type SaleForm = { unit: string; sold_on: string; price_lakh: string }
export type Question = { name: string; before: number; after: number }

export const markDone = (id: number, csrf: string) => post(`/api/dashboard/alerts/${id}/done`, {}, csrf)
export const markSold = (lead: number, sale: SaleForm & { reduce?: 'yes' | 'no' }, csrf: string) =>
  post<{ saved?: true; question?: Question }>(`/api/dashboard/leads/${lead}/sale`, sale, csrf)
export const undoSale = (lead: number, sale: number, csrf: string) =>
  post<{ undone: boolean }>(`/api/dashboard/leads/${lead}/sale/undo`, { sale }, csrf)

export type Answer<Page> = { frame: Frame; page: Page }

/** The last answers, only in memory. The Back button shows them at once, and then they are
 *  loaded again. A refresh or a login starts empty. */
const seen = new Map<string, Answer<unknown>>()
const REMEMBERED = 20
/** For tests. */
export const forget = () => seen.clear()

/** Time for the next letter, so a search is not sent for each one. */
const TYPING_MS = 250
const pageOf = (path: string) => path.split('?')[0]
const withoutSearch = (path: string) => {
  const query = new URLSearchParams(path.split('?')[1])
  query.delete('q')
  return `${pageOf(path)}?${query}`
}

/** Loads the data of one address. While the filters change, the old rows stay until the new
 *  ones are there. The frame stays for as long as the dashboard is open. */
export function useData(path: string) {
  const [last, setLast] = useState<{ path: string; answer: Answer<unknown> }>()
  const [failed, setFailed] = useState<{ path: string; error: ApiError }>()
  const [loading, setLoading] = useState(true)
  const newest = useRef(0)
  const before = useRef('')

  const reload = useCallback(async () => {
    const mine = ++newest.current
    setLoading(true)
    try {
      const answer = await request<Answer<unknown>>(`/api/dashboard${path}`)
      if (mine !== newest.current) return // something newer was asked for
      seen.delete(path)
      seen.set(path, answer)
      if (seen.size > REMEMBERED) seen.delete(seen.keys().next().value!)
      setLast({ path, answer })
      setFailed(undefined)
    } catch (problem) {
      if (mine !== newest.current) return
      setFailed({ path, error: asApiError(problem) })
    }
    setLoading(false)
  }, [path])

  useEffect(() => {
    const typing = before.current !== path && withoutSearch(before.current) === withoutSearch(path)
    before.current = path
    const timer = setTimeout(reload, typing ? TYPING_MS : 0)
    return () => {
      clearTimeout(timer)
      newest.current++
    }
  }, [path, reload])

  const exact = last?.path === path ? last.answer : seen.get(path)
  const older = last && pageOf(last.path) === pageOf(path) ? last.answer : undefined
  const error = failed?.path === path ? failed.error : undefined
  return {
    frame: exact?.frame ?? last?.answer.frame ?? (error?.more.frame as Frame | undefined),
    page: (exact ?? older)?.page,
    /** The page is really for this address, and not for the filters before. */
    exact: exact !== undefined,
    error,
    loading,
    reload,
  }
}
