# Project brief

## Goal
A Rust AI agent that handles buyer enquiries for builders and construction companies that sell their own residential projects. It chats with buyers, learns their budget, area and BHK, suggests the builder's matching projects, books site visits, and alerts the builder's sales team when a buyer is serious or needs a person.

## Scope
- Buyer enquiries only: questions, project search, site visits and alerts to the sales team.
- It does not manage construction work.
- The customer is a builder, not a general property agency.

## Tools the agent has
- get_lead: the current lead's name, saved requirements and booked visits
- search_projects: find projects that match the buyer's needs
- save_requirements: save area, BHK and budget (any can be missing)
- book_site_visit: book a visit to a real project, from tomorrow onwards, 10:00 to 18:00
- alert_human: tell the builder's sales team (saved, and prints [ALERT] for now)

There is no send_message tool: the AI's reply is the message.

## Build order
1. search_projects with fake data (done)
2. Connect the AI model (done)
3. The agent loop (done)
4. The other tools (done)
5. Save data to a database (done)
6. WhatsApp, for one test builder (next)

## Later, not now
Do not build any of this until I ask.
- Many builders in one app. Each builder will have separate projects, leads, staff and WhatsApp number, and must never see another builder's data.
- More project details: possession date, RERA number, floor plans, brochures and payment plans.

## AI model
- We use the Google Gemini API free tier for testing, with fake data only. Google may use free tier messages to improve its products, so never send real buyer details.
- All Gemini code lives in src/llm.rs behind the ChatModel trait, so we can switch to Claude later.
- Settings are GEMINI_API_KEY, MODEL and the optional FALLBACK_MODEL in .env (see .env.example).
- A 503 or a timeout is retried up to 3 times. If the model is still busy (503), FALLBACK_MODEL is tried once.
- Tests use saved JSON in tests/fixtures. cargo test must never call the real API.

## Agent loop
- src/agent.rs runs the loop: at most 5 AI calls per buyer message, then a polite message.
- Tool inputs from the AI are always checked. Mistakes go back to the AI as {"error": "..."}.
- The AI's full response is sent back unchanged, because Gemini needs its thought signatures.
- The AI is told the date and time in India with every buyer message.
- Every AI call gets the lead's saved data from the database, as it was when the buyer message arrived. So if the AI fails after a tool saved something, the next reply still knows.
- If an AI call fails, that buyer message is left out of the AI's history so it can be sent again. It stays in the messages table.
- On start, the last 20 messages are loaded as plain text.

## Tools and data
- src/tools.rs has the tools and their checks. Every call prints a [tool] line.
- src/store.rs has the LeadStore trait and plain types. src/sqlite.rs is the only file with SQL.
- The lead id comes from our code. Never add a lead id to a tool's inputs.
- A lead can have one upcoming visit per project. Changes go to a salesperson.
- alert_human uses a fixed list of reasons and alerts once per reason.
- visit_booked alerts are sent by Rust code, in the same transaction as the visit. The AI must not send them.

## Database
- SQLite with sqlx. DATABASE_URL is in .env; the default is sqlite://lead-agent.db.
- Migrations are in migrations/ and run on start. Never edit one that has already run; add a new file.
- SqliteStore::seed adds the fake lead and projects on start. It must stay safe to run twice.
- All dates and times are India time.
- Tests use a temporary database, never lead-agent.db.
- `cargo run` starts the chat. `cargo run -- report` prints leads, visits and alerts.

## Rules
- Build only the step I ask for, then stop.
- Use fake data only. Never add real names or phone numbers.
- Keep API keys in .env and never commit that file.
- Limit the number of steps in the agent loop.
- Never ask about caste or religion, or use them to judge a lead.
- Never invent projects or prices. Only use results from search_projects.
- Only share project details stored in the database. Never guess a missing one, such as a possession date or RERA number.
- Write tests for each step.
- I know PHP/Laravel but I am new to Rust. Explain new code simply and compare it to PHP.
