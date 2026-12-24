import { Badge, ButtonLink } from '../ui'
import '../ui/ui.css'
import { Sky } from '../sky/Sky'
import './landing.css'

const DEMO = '/c/demo-homes'

const DOES = [
  {
    title: 'Replies to every enquiry',
    text: 'Buyers open your chat link and ask in their own words, day or night. The assistant learns their area, budget and type of property, and shows the projects that fit.',
  },
  {
    title: 'Books site visits',
    text: 'The buyer picks a day and time within your visiting hours. The visit is saved, and your sales team gets an alert with the details.',
  },
  {
    title: 'Works with your CRM',
    text: 'Connect a CRM that has a REST API. Properties come from there, and leads and visits go back. Without a CRM, use the dashboard that is included.',
  },
  {
    title: 'Tracks your ads',
    text: 'Give each ad its own chat link. See how many leads, site visits and sales came from it. Type in what you spent to see the cost of each lead.',
  },
]

const NEVER = [
  {
    title: 'Make up a price or a feature',
    text: 'It answers from the details you saved. If something is missing, it says so and offers to ask your sales team.',
  },
  {
    title: 'Promise a visit that is not saved',
    text: 'A buyer reads "booked" only after the visit is really saved.',
  },
  {
    title: 'Pretend to be a person',
    text: 'Every chat page says that it is an AI assistant.',
  },
  {
    title: 'Share your buyers',
    text: 'Your leads, chats and projects are kept apart from those of other builders.',
  },
]

function Buttons() {
  return (
    <div className="landing-buttons">
      <ButtonLink look="main" href={DEMO}>Try the demo</ButtonLink>
      <ButtonLink href="/login">Log in</ButtonLink>
    </div>
  )
}

/** An example of a chat. The project and its price are from the demo data. */
function ExampleChat() {
  return (
    <figure className="example">
      <div className="example-chat">
        <p className="says buyer"><span className="visually-hidden">Buyer: </span>Hi, any 2 BHK in Baner under 90 lakh?</p>
        <p className="says"><span className="visually-hidden">Assistant: </span>Yes, this one fits your budget. Would you like to see it?</p>
        <div className="example-card">
          <strong>Demo Green Heights</strong>
          <span>2 BHK flat in Baner</span>
          <span>from ₹85 lakh</span>
        </div>
        <p className="says buyer"><span className="visually-hidden">Buyer: </span>Saturday 4 pm</p>
        <div className="example-card">
          <strong>Site visit, Saturday 4:00 pm</strong>
          <Badge tone="good">Booked</Badge>
        </div>
      </div>
      <figcaption>A shortened example with a made-up project.</figcaption>
    </figure>
  )
}

export default function Landing() {
  return (
    <>
      <title>Property assistant for builders</title>
      <div className="hero">
        <Sky />
        <header className="landing-head">
          <span className="name">Property assistant</span>
        </header>
        <main className="hero-text">
          <div className="hero-words">
            <h1>Every property enquiry gets a reply, even at midnight</h1>
            <p>An AI assistant for builders who sell flats, villas, plots, shops and offices. It answers buyers, books site visits and alerts your sales team.</p>
          </div>
          <Buttons />
        </main>
      </div>

      <section className="does" aria-labelledby="does">
        <h2 id="does">From the first question to the site visit</h2>
        <ExampleChat />
        <ul>
          {DOES.map(({ title, text }) => <li key={title}><h3>{title}</h3><p>{text}</p></li>)}
        </ul>
      </section>

      <section className="never" aria-labelledby="never">
        <h2 id="never">What it will never do</h2>
        <ul>
          {NEVER.map(({ title, text }) => <li key={title}><h3>{title}</h3><p>{text}</p></li>)}
        </ul>
      </section>

      <section className="closing" aria-labelledby="closing">
        <h2 id="closing">Ask it something a buyer would ask</h2>
        <p>The demo belongs to Demo Homes, a made-up builder. It is only for testing, so please don't type a real name or phone number.</p>
        <Buttons />
      </section>

      <footer className="landing-foot">
        <p>Property assistant helps builders sell. It does not manage construction work.</p>
      </footer>
    </>
  )
}
