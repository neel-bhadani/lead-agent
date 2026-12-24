import type { Tone } from '../ui'

/** The example at the bottom of the card: words, and sometimes a status. */
type Example = { text: string; tone?: Tone }
export type FloorText = { title: string; text: string; example: Example[] }

/** The text of the 5 floors. The first one is at the bottom of the building. The page may
 *  only say what the app really does. */
export const FLOORS: FloorText[] = [
  {
    title: 'It answers the first message',
    text: 'Buyers open your chat link and ask in their own words, day or night. No app and no form.',
    example: [{ text: '"Any 2 BHK in Baner under 90 lakh?"' }],
  },
  {
    title: 'It shows homes that fit',
    text: 'It learns the area, budget and type, then shows only projects you saved. It never makes up a price.',
    example: [{ text: 'Demo Garden Residency' }, { text: 'from ₹88 lakh' }],
  },
  {
    title: 'It books the site visit',
    text: 'The buyer picks a day and time inside your visiting hours, then presses Confirm.',
    example: [{ text: 'Saturday, 4:00 pm' }, { text: 'Booked', tone: 'good' }],
  },
  {
    title: 'It calls your team when needed',
    text: 'Your sales team gets an alert for each visit, and for questions that need a person.',
    example: [{ text: 'Asks for a lower price' }, { text: 'Open', tone: 'attention' }],
  },
  {
    title: 'It fits the way you work',
    text: 'Connect your CRM, or use the dashboard that is included. Each ad gets its own link, so you see which one brings buyers.',
    example: [{ text: 'Baner Diwali Ad' }, { text: 'Leads, visits and sales' }],
  },
]
