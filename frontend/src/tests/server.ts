import { vi } from 'vitest'
import type { AlertRow, Frame, LeadData, LeadRow, LeadsData } from '../dashboard/data'

/** Answers instead of Rust. No test uses the network, and an address that a test doesn't
 *  expect fails it. All names and numbers are made up. */

export type Sent = { method: string; path: string; csrf: string | null; body: unknown }
type Reply = { status?: number; body: unknown }

export function serve(answer: (sent: Sent) => Reply | undefined) {
  const sent: Sent[] = []
  vi.stubGlobal('fetch', async (path: string, options: RequestInit = {}) => {
    const request = {
      method: options.method ?? 'GET',
      path,
      csrf: new Headers(options.headers).get('X-CSRF-Token'),
      body: options.body ? JSON.parse(String(options.body)) : undefined,
    }
    sent.push(request)
    const reply = answer(request)
    if (!reply) throw new Error(`Nobody expected ${request.method} ${path}`)
    return new Response(JSON.stringify(reply.body), { status: reply.status ?? 200 })
  })
  return sent
}

export const LOGGED_OUT = { status: 401, body: { error: 'Please log in.' } }

export const frame = (changes: Partial<Frame> = {}): Frame => ({
  brand: 'Demo Homes', initial: 'D', csrf: 'the-token', open_alerts: 1, connected: false,
  user: 'Fake Owner', owner: true, slug: 'demo-homes', switched_off: false, ...changes,
})

export const leadRow = (id: number, changes: Partial<LeadRow> = {}): LeadRow => ({
  id, name: `Fake Buyer ${id}`, phone: '+919800000001', kind: 'Flat', area: 'Baner', bhk: '2',
  budget: '₹90 lakh', status: { key: 'new', label: 'New' }, last_message: 'Today, 10:00',
  campaign: 'Direct', demo: false, ...changes,
})

export const leadsData = (rows: LeadRow[], changes: Partial<LeadsData['leads']> = {}): LeadsData => ({
  projects: [{ id: 1, name: 'Demo Green Heights' }, { id: 2, name: 'Demo Sky Towers' }],
  statuses: [{ key: 'attention', label: 'Needs attention' }, { key: 'new', label: 'New' }],
  areas: ['Baner'], bhks: ['2'], all: 1000,
  leads: { rows, total: rows.length, page: 1, pages: 1, ...changes },
})

export const alertRow = (id: number, changes: Partial<AlertRow> = {}): AlertRow => ({
  id, lead_id: 7, name: 'Fake Buyer 7', phone: null, reason: 'Loan question',
  summary: `Summary ${id}`, time: 'Today, 11:00', done: null, ...changes,
})

export const leadData = (changes: Partial<LeadData['sale']> = {}): LeadData => ({
  lead: leadRow(7), projects: [], latest_campaign: null, first_seen: 'Today, 09:00', answers: [],
  pending: null, visits: [], alerts: [], messages: [],
  sale: {
    current: null, undone: [], elsewhere: false, today: '2026-12-22',
    projects: [{ name: 'Demo Green Heights', units: [{ id: 11, name: '2 BHK Flat' }] }], ...changes,
  },
})
