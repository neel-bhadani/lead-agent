import type { ReactNode } from 'react'
import { Badge } from '../ui'

/** Pictures in the design of the real app. All data is from the made-up builder Demo Homes.
 *  A screen reader gets one sentence instead of the small parts. What has the class "extra"
 *  is left out when there is little room. */
function Picture({ label, children }: { label: string; children: ReactNode }) {
  return <div className="room"><div className="picture" role="img" aria-label={label}>{children}</div></div>
}

const Buyer = ({ children }: { children: string }) => <p className="bubble buyer">{children}</p>
const Assistant = ({ children }: { children: string }) => <p className="bubble">{children}</p>

export function LateChat() {
  return (
    <Picture label="A chat on a Sunday evening. A buyer asks if 2 BHK flats are still available, and the AI assistant replies in the same minute.">
      <div className="panel late">
        <div className="chat-head"><strong>Demo Homes</strong><span>AI assistant</span></div>
        <p className="when">Sunday, 9:40 pm</p>
        <Buyer>Hi, do you still have 2 BHK flats?</Buyer>
        <Assistant>Yes, in two projects. Which area do you prefer?</Assistant>
        <div className="extra"><Buyer>Baner, if possible</Buyer></div>
      </div>
    </Picture>
  )
}

export function MatchAndVisit() {
  return (
    <Picture label="A project card, Demo Green Heights in Baner with a 2 BHK flat from 85 lakh rupees, and below it a booked site visit for Saturday at 4 pm.">
      <div className="extra bubble-row"><Buyer>2 BHK in Baner under 90 lakh?</Buyer></div>
      <div className="panel">
        <strong className="panel-title">Demo Green Heights</strong>
        <span>Baner</span>
        <div className="unit"><span>2 BHK Flat</span><strong>from ₹85 lakh</strong></div>
      </div>
      <div className="panel visit">
        <span>Site visit</span>
        <strong className="panel-title">Saturday, 4:00 pm</strong>
        <Badge tone="good">Booked</Badge>
      </div>
    </Picture>
  )
}

const CAMPAIGNS = [
  { name: 'Demo Facebook ad', leads: 24, visits: 6, sales: 1 },
  { name: 'Demo Google ad', leads: 18, visits: 7, sales: 2 },
  { name: 'Direct', leads: 9, visits: 2, sales: 0 },
]

export function CampaignReport() {
  return (
    <Picture label="A campaign report with demo data. For each ad it shows the leads, visits and sales.">
      <div className="panel">
        <div className="chat-head"><strong>Campaigns</strong><Badge>Demo data</Badge></div>
        <div className="report">
          <span>Ad</span><span>Leads</span><span>Visits</span><span>Sales</span>
          {CAMPAIGNS.map(({ name, leads, visits, sales }) => [
            <strong key={name}>{name}</strong>,
            <span key={`${name} leads`}>{leads}</span>,
            <span key={`${name} visits`}>{visits}</span>,
            <span key={`${name} sales`}>{sales}</span>,
          ])}
        </div>
      </div>
    </Picture>
  )
}

export function ConfirmVisit() {
  return (
    <Picture label="A site visit that is not booked yet, with the buttons Confirm and Change for the buyer, and an alert for the sales team that a buyer wants to talk to a person.">
      <div className="panel visit">
        <span>Site visit</span>
        <strong className="panel-title">Demo Green Heights</strong>
        <span>Saturday, 4:00 pm</span>
        <Badge tone="attention">Not booked yet</Badge>
        <div className="picture-buttons"><span>Confirm</span><span>Change</span></div>
      </div>
      <div className="panel extra">
        <span>Alert for your team</span>
        <strong className="panel-title">Wants to talk to a person</strong>
      </div>
    </Picture>
  )
}
