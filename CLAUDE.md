# Project brief

## Goal
A Rust AI agent that follows up real estate leads for small agencies. It chats with buyers, learns their budget, area and BHK, suggests matching projects, books site visits, and alerts a salesperson when a buyer is serious.

## Tools the agent has
- get_lead: the current lead's name, saved requirements and booked visits
- search_projects: find projects that match the buyer's needs
- save_requirements: save area, BHK and budget (any can be missing)
- book_site_visit: book a visit to a real project, from tomorrow onwards, 10:00 to 18:00
- alert_human: tell a salesperson (prints [ALERT] for now)

There is no send_message tool: the AI's reply is the message.

## Build order
1. search_projects with fake data
2. Connect the AI model
3. The agent loop
4. The other tools
5. Save data to a database
6. WhatsApp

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
- If an AI call fails, that buyer message is removed from the history so it can be sent again.

## Tools and data
- src/tools.rs has the tools and their checks. Every call prints a [tool] line.
- src/store.rs has the LeadStore trait. MemoryStore keeps one fake lead until the database in step 5.
- The lead id comes from our code. Never add a lead id to a tool's inputs.
- A lead can have one upcoming visit per project. Changes go to a salesperson.
- alert_human uses a fixed list of reasons and alerts once per reason, except visit_booked, which alerts once per booking.

## Rules
- Build only the step I ask for, then stop.
- Use fake data only. Never add real names or phone numbers.
- Keep API keys in .env and never commit that file.
- Limit the number of steps in the agent loop.
- Never ask about caste or religion, or use them to judge a lead.
- Never invent projects or prices. Only use results from search_projects.
- Write tests for each step.
- I know PHP/Laravel but I am new to Rust. Explain new code simply and compare it to PHP.
