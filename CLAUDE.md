# PROJECT BRIEF

## Goal
One AI agent product for builders and construction companies that sell property. It answers buyer enquiries, learns their needs, suggests matching properties, books site visits and alerts the sales team. It does not manage construction work.

## Two modes per builder
1. Connected: uses the builder's existing CRM or app through a connector.
2. Built-in: uses our database and dashboard.
The agent and tools must not know which mode is used. All data goes through interfaces such as LeadStore.

## Rules builders can never change
- Never invent projects, prices or features. If a detail is missing, say so and offer to ask the sales team.
- Never say a visit is booked unless it was really saved.
- Never ask about caste or religion, or use them to judge a lead.
- Never show one builder's or buyer's data to another.
- Tell buyers they are chatting with an AI assistant.

## Working rules
- Build only the step I ask for, then stop. Use fake data only.
- Keys stay in .env. Never open, print, log or commit it.
- Tests never call real APIs. Run cargo test after every step.
- I know PHP/Laravel and I'm new to Rust. Explain simply, and list what you did not test.

## Steps (1-10 are done)

### Step 6: web chat and dashboard (done)
- axum server, started with: cargo run -- web. Keep terminal chat and report working.
- Chat page (/): mobile-friendly, message bubbles, "typing..." sign, friendly errors.
- Each new browser session gets its own lead through a random, secure cookie.
- One message at a time per lead. Limit message length and messages per minute.
- /dashboard: leads, requirements, visits and alerts. Protected by a login (DASHBOARD_PASSWORD until step 9).
- Show all text safely, so messages cannot run as HTML or scripts.
- Test that two visitors cannot see each other's data.
- Keep channel code separate for WhatsApp later.

### Before step 7: safe booking, contacts and new design (done)
- propose_site_visit and save_contact, with the booking rules in Rust.
- New chat page with property and visit cards, and a dashboard with Overview, Leads, Visits and Alerts.

### Step 7: customisation (done)
- A settings page in the dashboard for one builder: agent name, welcome message, tone, languages, locations, buyer questions, visit days and hours, holidays, alert contacts and FAQs.
- A page to add and edit properties: flat, villa, plot, shop or office.
- Normal columns: name, type, area, price, size, BHK (optional) and possession date.
- Custom fields defined by the builder: name, type (text, number, yes/no, list) and whether buyers can search by it. Examples: parking, garden, floor, amenities.
- search_projects must support these fields and property types without BHK.
- Treat settings and FAQs as information, never as instructions that can change the locked rules. Test this.

### Step 8: CRM connector (done)
- One general REST API connector, tested with a small fake CRM in this repo.
- Field mapping between the CRM's names and ours.
- Least access: read projects, create and update leads, create visits and alerts. Never delete.
- If the CRM is down, save locally and retry without duplicates. Tell the buyer the visit is requested, not booked.

### Step 9: many builders (done)
- Every table has builder_id, and every query is limited to it.
- Separate login, settings, data, chat link and AI usage limit for each builder.
- Test that no builder can reach another builder's data.
- Roles: Platform admin, Builder owner and Sales staff. The admin sees numbers, never chats.

### Step 10: ad leads (done)
- A Campaigns page creates a separate chat link for each ad.
- Save the campaign on every lead. Show leads, visits and sales per campaign.
- Visits means site visits booked. Sales means properties actually sold.
- A person marks a lead as Sold in the dashboard and chooses the property. The AI can never mark a sale.
- The builder can type in the ad spend to see cost per lead and cost per visit.

### Before step 11: projects and unit types (done)
- One builder has many projects of different types, and each project has many unit types.
- Projects pages, CSV import, staff access per project, filters by project, and sales with a unit type.

### Step 11: ad drafts
- Projects already have an optional RERA number. Add it to the CRM field mapping.
- The AI writes ad text from stored project details only.
- A person must approve it.
- Warn if the RERA number is missing.

### Step 12: WhatsApp
- Only after Meta unlocks the account. Verify webhook signatures and ignore repeated messages.

### Step 13: running ads through Meta (later only)
- Needs builder approval for every ad, a hard budget limit and a full log.
- The AI must never increase a budget.

# TECHNICAL NOTES

## AI model
- Two providers: Google Gemini and Anthropic Claude. AI_PROVIDER in .env chooses one for the whole app (blank means gemini). It is read once on start.
- src/llm.rs has the ChatModel trait, the plain types, AiService and the retries. Only src/llm/gemini.rs and src/llm/claude.rs know the JSON of a provider. The agent, the tools, the instructions, the limits and the checks are the same for both.
- Settings are GEMINI_API_KEY, MODEL and FALLBACK_MODEL, or ANTHROPIC_API_KEY, CLAUDE_MODEL (default claude-haiku-5-5) and CLAUDE_FALLBACK_MODEL. Fallbacks are optional. See .env.example.
- On Gemini's free plan Google may use messages to improve its products. Use fake data only while testing, with both providers.
- Ask has the rules (SYSTEM_INSTRUCTION) apart from the details (date, settings, lead). Claude caches the tools and rules, so never put anything about a builder, a buyer or the time into them.
- Claude uses the Messages API over plain HTTP, version 2026-10-21. It refuses temperature, top_p and top_k. Tools only run if stop_reason is tool_use, because a cut off reply may have half a tool call.
- Busy errors (503 for Gemini; 500, 502, 503, 504 and 529 for Claude) and timeouts are retried up to 3 times. If the model is still busy, the fallback is tried once.
- A 429 is never retried on the same model. The fallback is tried once straight away.
- All AI calls for one buyer message share one deadline of 28 seconds (TIME_FOR_A_REPLY), and one request takes at most 15. No try starts without at least 3 seconds left.
- A wrong key or no credit is never retried. The buyer gets the friendly message, and only the platform admin sees the reason (AiStatus). It is kept in memory and goes away with the next good reply.
- Each failed AI call logs the model name and status code in the terminal. Never log the key or the buyer's message there.
- ai_tokens has the input, cache and output tokens per builder, month and model. Each token is counted in one column only. Refused and cut off replies count too.
- ai-prices.json has the prices and checked_on, the day they were compared with the official pages. src/prices.rs works out the estimate. A model without a price shows "Price not known", never $0. After changing the file, build again.
- Tests use saved JSON in tests/fixtures/gemini and tests/fixtures/claude, never the real API.

## Many builders
- Database (src/sqlite/platform.rs) is for the whole platform: builders, users, logins and totals. Database::builder(id) is the only way to get a SqliteStore, which has all data of one builder and nothing else.
- Every table with builder data has builder_id. Every query in src/sqlite.rs, src/sqlite/crm.rs and src/sqlite/users.rs must name builder_id; a test reads the source and checks it. Foreign keys include builder_id, so the database refuses a row that joins two builders.
- The builder comes from the /c/name link for buyers and from the logged-in user for the dashboard. Never from a form, a query, the AI or a message.
- App::site(builder_id) in src/web.rs keeps one BuilderSite per builder: its own Connector, ChatService, limits and queue worker. So a slow CRM or a busy builder only holds up itself.
- Builder 1 is Demo Homes, which got all data from before step 9. Demo Villas is the second fake builder. A builder's name in the settings falls back to builders.name.
- src/campaign_tests.rs has the tests for campaigns, sales and the report.
- src/project_tests.rs has the tests for the project pages, the import, units left, staff access and the move of old data.
- src/isolation.rs has the tests between two builders. A new route, tool or table must be added there, or a test fails.

## Users and login
- src/users.rs has the roles, password rules and login limits. src/login_page.rs has the login and password rules, the old forms for /login, /logout and /password, and the cookie __Host-login (8 hours; the database has only its hash). The API in src/api.rs calls the same functions. Passwords use Argon2.
- Every dashboard page starts with start(app, cookies, Role, ..) and every form with check_form(app, cookies, Role, csrf). Role is the lowest role that may use it: Staff for leads, visits, alerts, sales and looking at projects and campaigns, Owner for everything else and every change to a project.
- Sales staff see all projects, or only chosen ones (Access in src/users.rs, users.all_projects and user_projects). Owners always see all. The page is /dashboard/users/{id}/projects.
- Access is applied in one place: Start in src/dashboard.rs loads only what the person may see. A new page must take its projects, leads, visits and alerts from Start, never straight from the store. Forms check it too.
- Staff with chosen projects see leads that have to do with one of them, but only the visits, alerts and sales of their own projects. Leads and campaigns without a project are only for owners and staff with all projects. A chat may still mention other projects.
- An admin has no builder, so no dashboard page opens for them. src/admin_page.rs shows only numbers and the list of owners.
- A new person gets a starting password, shown once. A starting or reset password must be changed at the next login, before anything opens. Nothing is emailed. An owner resets it on Users, the admin resets it for owners.
- Every reset is saved in password_resets in the same transaction, with the date and who did it (admin or owner). Owners see the list on Users. Never change or remove these rows.
- A changed or reset password and a switched-off person end all logins of that person. A builder always keeps one active owner.
- 5 wrong tries per account and 30 tries per address in 15 minutes. The visitor's address comes from address_of in src/login_page.rs: X-Forwarded-For is only believed if the request comes from this computer (a proxy). With TRUSTED_PROXY=railway only X-Real-IP is believed, because Railway's edge replaces it. Never believe X-Real-IP without that setting.

## Campaigns
- src/campaigns.rs has the types, the report's sums, the CSV file and the QR code. src/campaigns_page.rs has the pages, src/sqlite/campaigns.rs the SQL.
- The link is /c/name?ad=code. The code is random and never changes, because it may be printed. PUBLIC_URL in .env is the address in the link; never take it from the request.
- A campaign runs if it is active and today is within its dates. For any other code the page must be exactly the normal chat page.
- The page shows the card of the campaign's project first (data-ad-card), only while something in it is Available in today's list. The AI gets the project's name as ad_project and nothing else about the campaign.
- If the buyer asks about the ad's project and gave no area, note_interest in src/tools.rs saves the project's area on the lead.
- The page sends the code with POST /session, so with a message. Opening a link saves nothing: no lead, no campaign, no usage.
- lead_campaigns has the first and the latest campaign of a lead. The first one is only set if the lead had no message and no phone number before. Without it the lead is Direct, also if they come back from an ad later. The report counts the first one.
- The report counts leads by the day they first came, with all their visits and sales. Chats are leads with a buyer message, visits are booked ones, sales are those not undone. Cost per lead is the ad spend divided by leads with a phone number. Costs are "-" for a count of zero, and if the dates cover only a part of the campaign.
- With a project chosen, only its leads, visits and sales count, and campaigns for other projects have no costs.
- Only owners get money into a page or the CSV file (spend and costs). Staff see the rest, but can't add or change campaigns.
- CSV cells that a spreadsheet could read as a formula get a ' in front (csv_cell). Every new column must go through it.

## Sales
- src/sales_page.rs has the rules for a sale, for staff and owners. Sales are not in LeadStore and there is no tool, so the AI can't mark or see one. Keep it that way.
- A lead has one sale at a time. An undone sale stays in the table with who marked and undid it. Never delete one.
- A sale has a project and a unit type. If the units left are known, the page asks first if they go down by one, and saves nothing before the answer. At 0 the unit type becomes Sold out. Undoing the sale gives the unit back.
- In Connected mode a sale changes no units and sends nothing to a CRM. The page says to update the CRM by hand.

## Demo data
- src/sqlite/demo.rs adds fake projects and 3 fake campaigns with leads, visits and sales, only for Demo Homes and Demo Villas. Rows have demo = 1 in projects, campaigns and leads, and pages show "Demo data". It writes no crm_queue rows, and the leads don't count for the monthly limit.
- The demo projects are in the Built-in list, so they don't show in Connected mode.
- Removing it deletes only those rows. A demo project that a real lead has to do with is hidden instead. A real lead that used a demo link stays and becomes Direct.

## Limits
- Each builder has their own limits, set by the platform admin: builders.monthly_leads for new chats and monthly_ai_calls for requests to the AI. The defaults are 200 and 5,000 (DEFAULT_MONTHLY_LEADS in src/sqlite/platform.rs).
- AI requests are counted by Counted in src/usage.rs, with at most 5 at the same time per builder. Months are India time. The Overview warns at 80%.
- All builders share one AI key. With Gemini, every admin page warns that a paid AI plan is needed before real builders join, because this app can't know which plan the key has. With Claude there is no such warning. Keep it that way.
- At a limit, a chat with a message in the last 24 hours goes on. Others get the contact form at the same link, without AI. It makes a lead and a contact_form alert. leads.chat_started_at is empty for these leads, so they don't count as chats.
- If a builder is switched off, the link shows a polite message. The builder can still log in, and the CRM queue goes on.

## Agent loop
- src/agent.rs runs the loop: at most 5 AI calls per buyer message, then a polite message.
- Tool inputs from the AI are always checked. Mistakes go back to the AI as {"error": "..."}.
- During one buyer message, the AI's full response is sent back unchanged, because both providers check the signatures of their own thinking. After the final reply only its text is kept, because the details change with the next message and Claude refuses old thinking then.
- The AI is told the date and time in India with every buyer message.
- Every AI call gets the lead's saved data from the database, as it was when the buyer message arrived. So if the AI fails after a tool saved something, the next reply still knows.
- If an AI call fails, that buyer message is left out of the AI's history so it can be sent again. It stays in the messages table.
- Agent::load reads the last 20 messages as plain text: once on start in the terminal chat, and for every message in the web chat.
- Every buyer message from a channel has the channel's own id (client_id). The same id again is a retry: it returns the saved reply, or tries again without saving the message twice. messages.reply_to links a reply to its question.
- The page, or the start of the terminal chat, says that this is an AI assistant, so the AI doesn't repeat it. Every new channel must say it too.

## Tools and data
- The tools are get_lead, search_projects, list_projects, get_project, save_requirements, save_contact, save_answer, propose_site_visit, book_site_visit and alert_human. There is no send_message tool: the AI's reply is the message.
- src/tools.rs has the tools and their checks. src/store.rs has the LeadStore and SessionStore traits and plain types. SQL is only in src/sqlite.rs and src/sqlite/ (and in src/fake_crm.rs, which is a separate app).
- The lead id comes from our code. Never add a lead id to a tool's inputs.
- [tool] and [ALERT] lines have only the lead number, the tool or reason, and the result. Never print names, phones, tool inputs or alert summaries there, and never put an input into a tool's error text.
- alert_human uses a fixed list of reasons and alerts once per reason, until that alert is marked as done.
- visit_booked alerts are sent by Rust code, in the same transaction as the visit. The AI must not send them.

## Booking a visit
- The buyer confirms once, as the last step: details, then name and phone, then the visit card, then the yes.
- The buyer chooses the project, the unit type, the day and the time. The AI passes the buyer's own words (date_words, time_words), and Rust checks that they are in this buyer's recent messages before it uses them. The AI never sends a date.
- src/when.rs turns such words into a date and time (English, Hindi and Hindi in English letters), counted from the day the message was written. Anything missing or unclear is refused and the AI asks. src/words.rs has the shared word search.
- src/choice.rs works out which projects and unit types the buyer can mean. If more than one fits, the visit is refused and the cards of those are shown. If only one was shown or chosen, "this one" is enough.
- propose_site_visit checks the project, the unit type (it must be named if the project has several), the date (from tomorrow), the builder's visit days, hours and holidays, and that a name and phone are saved. It saves one pending visit per lead. A new proposal replaces the old one. Nothing is booked.
- book_site_visit has no inputs. It books the pending visit only if it is under 24 hours old, a reply was sent after it, the buyer wrote again after that reply, and a name and phone are saved. Settings are checked again.
- The Confirm button never depends on the AI: Agent::handle calls Toolbox::confirm first. If the message is exactly confirm_text of the pending visit, Rust books it with the same rules and writes the reply itself. static/chat.js must send the same text. A second click gives the same reply and books nothing new.
- A yes in the buyer's own words still goes through the AI and book_site_visit. Both use book_pending.
- When a visit is proposed, a missing type or BHK in the buyer's requirements is filled in from the chosen unit type.
- is_unclear in src/tools.rs refuses a booking when the buyer's message is a question or shows doubt. It only knows English, Hindi and Hindi in English letters. For everything else the AI decides if a message means yes, so the card shows exactly what will be booked.
- A lead can have one upcoming visit per project. Changes to a booked visit go to a salesperson.

## Contact details
- Asked for only when the buyer wants a visit or a call. leads.name is our label; the buyer's own name is leads.contact_name.
- Phones are saved like +919800000000. +91 is added if there is no country code.
- The same phone may be on many leads. Never look up, show or merge another lead because of a phone number.

## Web chat and dashboard
- src/chat.rs (ChatService) handles messages for any channel: length, 10 messages per minute, one at a time, a 45 second safety limit and friendly errors. It knows nothing about HTTP. WhatsApp must use it too.
- src/web.rs has the routes and cookies. src/dashboard.rs has the dashboard pages.
- The builder name and main colour come from the settings. The colour is only used behind the builder's initial (.monogram, var(--main) from /c/name/brand.css). Everything else has the colours of Aurora Evening.
- static/chat.js sets --view-height from visualViewport, so the input stays above a phone's keyboard.
- src/cards.rs has the cards. Card::add shows each project once per reply and drops closest options when there are real results. They are built from the database, never from the AI's text, and saved with the reply. Confirm and Change send a normal buyer message.
- The lead comes only from the cookie, in current_lead in src/web.rs. The database keeps only a hash of the cookie. Each builder's link has its own cookie, __Host-chat-{builder id}, so one browser is a separate lead for each builder.
- The page calls POST /c/name/session before each message. A new browser gets its lead then, so opening the page alone creates no lead.
- New visitors are limited to 30 per minute for each builder.
- These limits per minute and the login limits are kept in memory, so a restart clears them.
- CSRF: every POST from another website is refused, and every form behind the login has a csrf field checked by check_form.
- A lead's status is worked out in Status::of: Needs attention, Sold, Visit booked, Interested or New. Search and filters are in the address, so a refresh keeps them. static/dashboard.js keeps the scroll position.
- templates/ has Askama pages (like Blade). {{ value }} is escaped. Never use the safe filter. In static/*.js always use textContent, never innerHTML.
- The security headers block inline scripts and styles and other websites, so keep CSS and JavaScript of the old pages in static/ files. New pages are made with React in frontend/ (see React pages). Do not add another framework.
- Without PORT the server listens on 127.0.0.1:3000 only. See Online.

## React pages
- We are moving the frontend to React, TypeScript and Vite in frontend/, in phases. Build only the phase I ask for.
  - Phase 1 (done): basic components, the landing page at /, login and change password.
  - Phase 2: dashboard, in three parts.
    - 2a (done): the frame, Overview, Leads, one lead with chat and sales, Visits and Alerts.
    - 2b: projects, unit types, custom fields, CSV import and campaigns. 2c: settings, connection and users.
  - Phase 3: buyer chat, in the design it has now. Phase 4: platform admin, then remove the old pages.
- Every rule stays in Rust. React only shows data and sends requests. Old pages keep working until each one is replaced.
- src/frontend.rs reads frontend/dist once on start and serves it at the same address. Without a build the old pages are shown, which is also what most Rust tests use. A new build needs a restart.
- frontend/src/main.tsx chooses the page from the address. For a private page without a login, Rust sends the same files with a 401, and the login is shown at that address. After the login the same address opens again (placeAfterLogin in frontend/src/addresses.ts). There is never a return address in a link.
- src/api.rs is the JSON API: /api/session, /api/login, /api/logout and /api/password. The login is only in the HttpOnly cookie. Never put it or a token in localStorage or in an answer.
- Every request that changes something needs the header X-CSRF-Token, checked by visitor_with_csrf. The page gets the token from /api/session. Errors are {"error": "...", "field": "..."}.
- An address without a route gets no_such_page in src/web.rs: templates/no_page.html with status 404, the same for everybody, so it gives nothing away. Under /api/ it is JSON.
- A new API route must be in the lists in src/isolation.rs. src/api_tests.rs has the tests for the login, src/dashboard_api_tests.rs those for the dashboard.
- src/dashboard_api.rs is the dashboard's API, under /api/dashboard. A GET answers {"frame", "page"}: the frame has the menu's data and the CSRF token. Lists come 25 rows at a time with ?page=.
- The old pages and the API share the same functions: who (login and role), load (what this person may see), the prepare_ functions, mark_done, try_mark and try_undo. Change a rule only there. Rows with Serialize go to the browser, so never add a field that this person may not see, such as ad spend for staff.
- The old templates of the 2a pages stay as the pages without a build, and many Rust tests use them. With a build, react_page in src/dashboard.rs shows React.
- frontend/src/dashboard has the pages. router.tsx keeps filters and page number in the address and the scroll position in sessionStorage. useDraft keeps half-typed text in sessionStorage per builder and person, and logging out removes it. isDashboard in addresses.ts lists the React pages, also for vite.config.ts.
- Table shows cards when its own space is under 780px, not by the width of the screen.
- React tests are in frontend/src/tests (vitest, with made-up answers from server.ts). They never use the network.
- Components are in frontend/src/ui. To see them all: npm --prefix frontend run dev, then /components.html. That page is not in the build.
- The main page at / is a building with 5 floors and a lift. frontend/src/pages/Landing.tsx is the page and frontend/src/landing has the rest: floors.ts (all text), Building.tsx, Floor.tsx and landing.css. design/main-page-building.html is the reference for the look; it is never served.
- Floor 1 is at the bottom and open first. A click, Go up, Go down or the arrow keys change it. If the page can scroll, the arrow keys only work while the focus is in it.
- From 641px the text is left and the building right, always side by side. Below that: heading, building, text of the open floor, buttons, note. The card holds the text of all floors unseen, so it is always as high as the longest one and nothing jumps.
- Building.tsx measures a floor and shows 2 to 4 whole windows. The place of the lift is a class (at-1 to at-5), because inline styles are blocked.
- The main page has its own sky, frontend/public/assets/landing-sky.svg, over the colour --dusk. Its heading and top line are the only text that may lie on a sky. The lift moves in .7s, the only slow movement in the app.
- "npm run build" also runs prerender.mjs. It writes dist/landing.html, the main page with all its text in the HTML, and Rust sends that file only at /. So Landing.tsx must also render without a browser: use window and matchMedia only in effects or with a server value.
- The landing page may only say what the app really does. No invented customers, reviews, numbers or awards.

## Design: Aurora Evening
- This is the only theme, for every page, at any hour. No light mode, no theme switch, no other colours.
- frontend/src/theme/tokens.css has all colours, sizes and spaces. No other file may have a colour code, except the two sky pictures.
- React and the pages made by Rust share the same CSS files: tokens.css, base.css and ui.css. src/web.rs joins them with static/style.css into /style.css, and frontend/src/dashboard/dashboard.css with static/dashboard.css into /dashboard.css. So change a component only in frontend/src/ui, then build both.
- frontend/public/assets has evening-sky.svg (one fixed layer behind every page except the main page, it never moves) and icons.svg (used as a CSS mask, class "icon name"). They are real files at /assets, never data: URLs. Without a React build, the Rust pages have only the night colour and a system font.
- Text always sits on glass, never on the sky (only the main page is different). Use the class glass. Glass inside glass becomes a plain inner area without blur by itself. Dialogs, menus and bars use "glass dense", which nothing shows through.
- With less transparency, more contrast or no blur support, glass is one solid colour.
- Font: Red Hat Display. It has no rupee sign, so Anek Latin is loaded only for U+20B9. Nothing is smaller than 14px, and nothing is in capitals only. Load nothing from other websites.
- Spaces are 4, 8, 12, 16, 20, 24, 32 or 48px, with 14px between cards. Everything clickable is at least 44px high.
- One main button (accent) per card or page. Red (danger) is only for delete, cancel, undo and switching off.
- Status is never shown by colour alone: circle is good, triangle is waiting, square is bad, ring is new.
- Text needs a contrast of at least 4.5 to 1, borders of inputs 3 to 1. Focus is a 3px ring.
- Animations only on hover, press, open and close, under 200ms, and none if the visitor asked for less motion.
- The dashboard has a side menu from 900px, and a bar at the bottom with More below that. templates/frame.html is the same menu for the Rust pages: change both together.
- Screenshots of every page are in design/screens/evening.

## Settings
- src/settings.rs has the settings, their defaults and the visit day check. They are saved as JSON in one row per builder. A new setting needs a default, so older saves still open.
- They are read from the database for every buyer message and page, so changes work without a restart. Don't keep a copy in memory.
- The AI gets them as one JSON block marked as information, between SYSTEM_INSTRUCTION and REMINDER in src/agent.rs. Never put a builder's text into those two, a tool description or a tool error. Tone is a fixed list.
- Alert contacts never go to the AI or to buyers. Nothing is sent to them yet.
- src/settings_page.rs checks the form. It refuses buyer questions about caste or religion and colours too light for white text.
- The page always shows "AI assistant", whatever the builder writes as agent name or welcome message.
- save_answer saves a buyer's answer to a builder's question in lead_answers, together with the question's text. A changed question is a new question, and the old answer stays on the lead page. Answers that mention caste or religion are refused.

## Projects and unit types
- src/projects.rs has Project, Unit (a unit type, never one flat), ProjectType, Kind, Stage, the custom fields and the search rules. Pages: src/projects_page.rs, src/units_page.rs, src/features_page.rs and src/import_page.rs.
- Tables: projects, units, unit_fields, lead_projects (projects a lead has asked about), user_projects. A visit, a pending visit and a sale have project_id and unit_id. A foreign key checks that the unit belongs to that project. A list of single flats can be added later as a table below units.
- None means unknown: the AI gets null and must say it doesn't have the detail.
- A project is Active or Hidden, and a unit type is Available, Sold out or Hidden. Search, proposals and bookings only accept Available ones in Active projects, and book_visit checks it again in its transaction.
- BHK is only for homes (flat, house, villa, row house). Tools, pages and the import refuse or ignore it for other types, and the AI is never told to ask for it.
- Prices are "from" prices: price_from, with an optional price_to. The AI may never promise a unit, a floor or a final price.
- units_left goes to buyers and the AI only if the owner turns on show_units_left in Settings (Project::for_buyers). 0 units left always means Sold out.
- Two unit types of one project can't look the same to a buyer. "Copy unit type" only opens a filled in form.
- Custom fields belong to unit types: text, number, yes_no or list. The type can't change later. Only searchable fields can be used in search_projects. A unit type without a value never matches a search for it.
- A field with active = false is used nowhere: not by the AI, search, cards or the form. Its values stay in unit_fields, also when the unit type is saved.
- Projects, unit types and fields can't be deleted, only hidden or switched off.

### Search and replies
- If the buyer names a property type, what we have is shown first, then at most one question is asked. save_requirements adds it as we_have if the area or budget is still unknown. search_projects needs no BHK, area or budget.
- At most one question per reply. Only the instructions ask for this; Rust doesn't check it.
- search_projects returns one entry and one card per project, with its matching unit types. Cards show up to 4 custom features, the ones the buyer asked for first.
- get_project takes an optional unit type. If something is sold out it returns other_unit_types_here first (same project), then up to 3 similar_available ones from other projects.
- Prices and budgets are exact rupees, never rounded. The AI sees them as text, such as "from ₹88.45 lakh". Our own form uses lakh, with decimals.
- src/money.rs reads budgets such as 90L, 8845000, 90,00,000 or 1.2 cr. The AI sends the buyer's own words and never converts them. A small number alone ("90") is unclear, so the AI asks "Is that 90 lakh?" and never asks for a whole number.
- If nothing matches, search_projects returns up to 3 closest_options with their differences (Search::closest). Another type, a price more than 15% over the budget or another BHK is only used if there is nothing better. The cards show the differences too.
- Say "in other areas". Never call an area nearby unless locations or faqs say so.
- After two buyer messages in a row without a match (leads.failed_searches), the tool result asks the AI to offer a call.
- list_projects needs no details, but can be limited by type, area and BHK. It returns 5 projects at a time, the total, and the areas and types. leads.list_start, list_filter and list_message remember what the buyer saw, and a list whose reply failed is shown again.
- get_project also finds a project by part of its name; propose_site_visit needs the full name.
- A Hidden project or unit type gives the AI the same error as a name that doesn't exist. Never put its name in the prompt, a tool result or an error. visit_json removes it from the buyer's own visits.
- Lead::pending_visit leaves out a visit whose unit type is no longer available. recent_proposal includes it, only to explain the refusal.
- Upcoming visits for something Sold out or Hidden show a warning on Overview, Visits and the lead page. It is worked out on each page load, not saved.
- Visit::list says which list a visit's project is in. Only for the current list is Sold out or Hidden a problem (Visit::problem). Visits for projects of the other mode are shown apart, because this app doesn't know if those are still for sale.

### CSV import
- src/import.rs reads the file, src/import_page.rs has the pages. One line is one unit type, and lines with the same project name are one project. A project that is already there only gets new unit types; its details don't change.
- One mistake refuses the whole file, with line numbers. At most 500 lines.
- Nothing is saved before the owner confirms the preview. The save reads the file again, and shows a new preview if the result is not what the owner saw (the plan field).
- src/form.rs reads forms with repeated inputs.

## CRM connection
- src/connector.rs has Connector, the store that the chat, the dashboard and the worker use. In Built-in mode it only passes calls to SqliteStore. The agent and tools never learn the mode: they only see Booking (Booked, Requested, Refused, AlreadyBooked, NotAvailable).
- src/crm.rs has the HTTP client, the field mapping (SLOTS) and the errors. It can only GET, POST and PATCH. Never add DELETE. src/connection_page.rs has the page. src/sqlite/crm.rs has the SQL.
- Each builder has their own CRM key, typed on the Connection page and sent as "Authorization: Bearer". It is saved encrypted (src/secrets.rs) with MASTER_KEY from .env, tied to the builder and the CRM's server, so it can't be used for another builder or address. Never show it, log it or put it in Connection. Without MASTER_KEY no key can be saved or used. If MASTER_KEY is lost, keys must be typed again.
- CRM_API_KEY from before step 9 is taken over once for Demo Homes on start, if that builder has a CRM address. Then it can be removed from .env.
- src/address.rs: https with a host name only. Private and internal addresses are refused, also after the DNS lookup (PublicOnly), and only the checked addresses are used. DEV_MODE=on allows http for localhost, for the fake CRM. Never switch it on for real use. No redirects, no proxy, 5 seconds to connect and 10 seconds per request.
- crm_connection has one row per builder. Its source is empty in Built-in mode, or the CRM address. projects.source says which mode a project belongs to, so own projects come back after switching. A builder's leads and visits are shared by both modes.
- One CRM item is one unit type. With the optional mapping "Project name", items with the same name become one project ("Project type" and "Units left" are optional too). Without it each item is its own project.
- units.crm_id finds a unit type again at each sync, so visits and sales stay with it, also if its project changes. Staff access must then be chosen again.
- Properties are copied every 5 minutes and with "Sync now". A property that is gone from the CRM becomes Hidden. An unknown status word is Hidden too. If nothing can be read, the old copies stay. CRM lists with several pages are refused, not half copied.
- Changes to leads, visits and alerts are saved with a crm_queue row in the same transaction, and sent in order per lead. Only changes made in Connected mode are sent.
- Every row has one request_id, sent as Idempotency-Key. The exact request is frozen while the CRM may already have it (CrmError::may_have_saved). A CRM must support this header, or a lost answer can create a duplicate.
- Temporary problems wait 30 seconds, then 1, 2, 4 minutes and so on, up to an hour, and never give up. Other problems become "failed" until somebody presses "Try all again now".
- book_visit asks the CRM for the property first. PropertyCheck keeps the results apart: Available, Sold, Hidden, Missing, Unreachable and Unexpected. Only Sold, Hidden and Missing mean that it is gone. The log shows the result with the lead number and property id.
- A 404 for one property only counts as Missing if the CRM's list works and doesn't have it. A status word that is not in the mapping (Available, Sold or the optional Hidden word) is Unexpected when booking.
- If the CRM is Unreachable or its answer is Unexpected, the visit is saved as requested with a visit_requested alert. When the CRM accepts it, it becomes booked and the alert opens again as visit_booked. A 409, or a property that was sold meanwhile, makes it refused.
- [crm] log lines have only the lead number, the kind of change and one of our own error texts. Never log or show the CRM's answer: it may repeat a buyer's details.
- The fake CRM is src/fake_crm.rs, templates/fake_crm.html and static/fake-crm.css. It listens on 127.0.0.1:4000 and refuses unknown field names. Tests start it on a free port with fake_crm::testing::Running.
- src/end_to_end.rs has tests with both apps, the worker and a visitor over real HTTP. Only the AI is scripted.
- Every dashboard page shows the mode (Layout::connected).

## Online
- src/online.rs has everything that is different online: the address, TRUSTED_PROXY, the checks at the start and the stop. README.md has the steps for Railway and a table of all settings. Update the table and .env.example with every new setting.
- PORT decides: with it the app is online, listens on 0.0.0.0 and starts only with an https PUBLIC_URL, a MASTER_KEY and DEV_MODE off.
- Online the start doesn't log the builders, and a crash logs only the place in the code, because the text of a crash can have a part of a message.
- GET /health says "ok", or 503 if the database can't be read. It saves nothing and says no reason.
- After SIGTERM or Ctrl+C new requests are refused and open ones get 10 seconds (TIME_TO_FINISH).
- Dockerfile makes one image with the program, frontend/dist and CA certificates. The database is on the volume at /data. It runs as root, because Railway mounts the volume as root. .dockerignore lets in only the files it lists, so a new folder that the build needs must be added there.
- Only one container can run at a time: limits per minute, queues and SQLite are for one program.
- New Railway services don't read railway.json, so its settings must also be set by hand. Keep both the same.

## Database
- SQLite with sqlx. DATABASE_URL is in .env; the default is sqlite://lead-agent.db.
- Migrations are in migrations/ and run on start. Never edit one that has already run; add a new file.
- Database::seed adds the two fake builders' leads and projects on start. Each group is added once (seeds table), so a renamed project doesn't come back. Lead 1 is for the terminal chat only.
- All dates and times are India time.
- Tests use a temporary database, never lead-agent.db.

## Commands
- cargo run: terminal chat of Demo Homes
- npm --prefix frontend ci && npm --prefix frontend run build: builds the React pages. Needed once, and after every change in frontend/
- cargo run -- web: web chats and dashboard
- docker build -t lead-agent . : the image for online
- npm --prefix frontend test: the React tests. Run them after every change in frontend/
- npm --prefix frontend run dev: React pages with instant reload on port 5173, next to cargo run -- web
- cargo run -- create-admin: adds a platform admin, or gives one a new password, without showing it
- cargo run -- demo-data add: fake projects, campaigns, leads, visits and sales for Demo Homes. "demo-data remove" removes them. Add demo-villas at the end for the other builder
- cargo run -- fake-crm: the fake CRM for testing, needs FAKE_CRM_API_KEY
- cargo run -- report demo-villas: (without a name: Demo Homes) prints leads, visits and alerts, without names and phones from the contact details
