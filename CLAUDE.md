# Project brief

## Goal
A Rust AI agent that follows up real estate leads for small agencies. It chats with buyers, learns their budget, area and BHK, suggests matching projects, books site visits, and alerts a salesperson when a buyer is serious.

## Tools the agent will have
- get_lead: read a lead's details
- search_projects: find projects that match the buyer's needs
- save_requirements: save budget, area and BHK
- send_message: reply to the buyer
- book_site_visit: book a visit
- alert_human: pass the chat to a salesperson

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
- If an AI call fails, that buyer message is removed from the history so it can be sent again.

## Rules
- Build only the step I ask for, then stop.
- Use fake data only. Never add real names or phone numbers.
- Keep API keys in .env and never commit that file.
- Limit the number of steps in the agent loop.
- Never ask about caste or religion, or use them to judge a lead.
- Never invent projects or prices. Only use results from search_projects.
- Write tests for each step.
- I know PHP/Laravel but I am new to Rust. Explain new code simply and compare it to PHP.
