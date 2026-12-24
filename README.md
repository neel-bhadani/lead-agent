# lead-agent

An AI assistant for builders who sell property. It answers buyers, suggests projects, books
site visits and alerts the sales team. How it works inside is in `CLAUDE.md`.

## On your own computer

1. Copy `.env.example` to `.env` and fill in the AI key and model.
2. `npm --prefix frontend ci && npm --prefix frontend run build`
3. `cargo run -- web`, then open http://localhost:3000

## Put it online

The app runs as one Docker container with a SQLite database on a volume. These steps are for
Railway.

1. Push the code to GitHub. `.env` and the databases stay on your computer.
2. In Railway, make a new project from that repository. Railway finds the `Dockerfile` by
   itself.
3. Add a volume to the service, with the mount path `/data`. **Without it, all data is lost
   with every new version.**
4. Under Networking, make a public domain for the service.
5. Under Variables, add the settings from the table that say "Yes" below. Don't add `PORT`:
   Railway sets it.
6. Under Settings, set the healthcheck path to `/health`, the restart policy to "On Failure"
   and the draining time to 15 seconds.
7. Deploy, and open `https://your-address/health`. It must say `ok`.
8. Make the first platform admin. Install Railway's command line tool, link the project, and
   run `railway ssh`. Inside, run `lead-agent create-admin`. For fake projects and leads, run
   `lead-agent demo-data add`.

`railway.json` has the same settings as step 6. But Railway's documentation says that new
services don't read this file, and that nobody can use it after 1 January 2027. So set them by
hand.

### Settings

| Setting | Needed online | What it is |
| --- | --- | --- |
| `AI_PROVIDER` | No | `gemini` (default) or `claude` |
| `GEMINI_API_KEY` | Yes, for Gemini | The key of Google Gemini. Secret |
| `MODEL` | Yes, for Gemini | The name of the Gemini model |
| `FALLBACK_MODEL` | No | Tried once if `MODEL` is busy or at its limit |
| `ANTHROPIC_API_KEY` | Yes, for Claude | The key of Anthropic. Secret |
| `CLAUDE_MODEL` | No | The Claude model. Default: `claude-haiku-5-5` |
| `CLAUDE_FALLBACK_MODEL` | No | Tried once if `CLAUDE_MODEL` is busy or at its limit |
| `PUBLIC_URL` | Yes | The address of the website, such as `https://example.com`. Must be https |
| `MASTER_KEY` | Yes | Locks the CRM keys in the database. Make one with `openssl rand -hex 32` and keep a safe copy. Secret |
| `TRUSTED_PROXY` | Yes, on Railway | `railway`. Without it all visitors look like one address, and one person can block the login for everybody. Leave it empty anywhere else |
| `PORT` | Set by Railway | The port to listen on. If it is set, the app runs online and checks the settings above |
| `DATABASE_URL` | No | Already `sqlite:///data/lead-agent.db` in the image. On your computer: `sqlite://lead-agent.db` |
| `DEV_MODE` | Must be off | `on` allows a CRM on your own computer, only for testing |
| `CRM_API_KEY` | No | Only for a database from before step 9 |
| `FAKE_CRM_API_KEY` | No | Only for the fake CRM on your computer |
| `FAKE_CRM_DATABASE_URL` | No | Only for the fake CRM. Default: `sqlite://fake-crm.db` |

### Good to know

- Railway's free plan has 512 MB of memory, 0.5 GB of disk and $5 of use each month. When
  that is used up, the app stops until the next month.
- On the free plan the app can go to sleep when nothing happens for some minutes. The next
  visitor wakes it up and waits a little longer. While it sleeps, nothing is sent to or copied
  from a CRM.
- A new version means a short break, because only one container can use the volume.
- Make a copy of the database from time to time. The volume is the only place with your data.
  Copy all files in `/data` that start with `lead-agent.db`: the newest data is in the `-wal`
  file.
- To check `TRUSTED_PROXY`: try 5 wrong logins for one made-up email address, then log in
  with your own account from another network. That must work.
- To try the image on your computer (Docker is needed):
  `docker build -t lead-agent .`
