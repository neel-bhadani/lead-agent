mod address;
mod admin_page;
mod agent;
mod api;
#[cfg(test)]
mod api_tests;
#[cfg(test)]
mod campaign_tests;
mod campaigns;
mod campaigns_page;
mod cards;
mod chat;
mod choice;
mod connection_page;
mod connector;
mod crm;
mod dashboard;
mod dashboard_api;
#[cfg(test)]
mod dashboard_api_tests;
#[cfg(test)]
mod end_to_end;
mod fake_crm;
mod features_page;
mod form;
mod frontend;
mod import;
mod import_page;
#[cfg(test)]
mod isolation;
mod llm;
mod login_page;
mod money;
mod online;
mod prices;
#[cfg(test)]
mod project_tests;
mod projects;
mod projects_page;
mod report;
mod sales_page;
mod secrets;
mod settings;
mod settings_page;
mod sqlite;
mod store;
mod token;
mod tools;
mod units_page;
mod usage;
mod users;
mod users_page;
mod web;
mod when;
mod words;

use std::error::Error;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use chrono::{FixedOffset, NaiveDateTime, Utc};

use agent::Agent;
use connector::{Connector, CrmAccess};
use crm::Crm;
use fake_crm::FakeCrm;
use frontend::Frontend;
use llm::{AiService, ChatModel};
use online::Proxy;
use secrets::MasterKey;
use sqlite::{Database, NewUser};
use store::{FAKE_LEAD_ID, FIRST_BUILDER_ID, LeadStore, SettingsStore};
use tools::Toolbox;
use usage::Counted;
use web::App;

const FAKE_CRM_ADDRESS: &str = "127.0.0.1:4000";
const DEFAULT_FAKE_CRM_DATABASE_URL: &str = "sqlite://fake-crm.db";
const DEFAULT_PUBLIC_URL: &str = "http://localhost:3000";
const DEFAULT_DATABASE_URL: &str = "sqlite://lead-agent.db";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    load_env()?;

    // args() starts with the program's own name, so skip it.
    let command = std::env::args().nth(1);
    match command.as_deref() {
        None => chat().await,
        Some("report") => report(std::env::args().nth(2)).await,
        Some("create-admin") => create_admin().await,
        Some("demo-data") => {
            let mut args = std::env::args().skip(2);
            demo_data(args.next(), args.next()).await
        }
        Some("web") => serve_web().await,
        Some("fake-crm") => serve_fake_crm().await,
        Some(_) => Err(
            "Unknown command. Use: cargo run, or cargo run -- web, create-admin, report, \
                demo-data or fake-crm"
                .into(),
        ),
    }
}

async fn open_database() -> Result<Database, Box<dyn Error>> {
    Ok(Database::open(&setting("DATABASE_URL", DEFAULT_DATABASE_URL)).await?)
}

/// Prints one builder's leads. `slug` is the name in the chat link.
async fn report(slug: Option<String>) -> Result<(), Box<dyn Error>> {
    let database = open_database().await?;
    let slug = slug.unwrap_or("demo-homes".to_string());
    let builder = database.builder_by_slug(&slug).await?;
    let builder = builder.ok_or("There is no builder with this chat link.")?;
    let leads = database.builder(builder.id).all_leads().await?;
    println!("{}\n", builder.name);
    println!("{}", report::report(&leads));
    Ok(())
}

/// Adds fake projects and campaigns with leads, visits and sales to one of the fake builders, or
/// removes exactly those again.
async fn demo_data(what: Option<String>, slug: Option<String>) -> Result<(), Box<dyn Error>> {
    let slug = slug.unwrap_or("demo-homes".to_string());
    if !sqlite::DEMO_BUILDERS.contains(&slug.as_str()) {
        let names = sqlite::DEMO_BUILDERS.join(" or ");
        return Err(format!("Demo data is only for {names}.").into());
    }
    let database = open_database().await?;
    database.seed().await?;
    let builder = database.builder_by_slug(&slug).await?;
    let builder = builder.ok_or("There is no builder with this chat link.")?;
    let store = database.builder(builder.id);
    let done = match what.as_deref() {
        Some("add") => match store.add_demo_data(india_now()).await? {
            true => {
                "Added fake projects, and 3 fake campaigns with leads, visits and sales.\n\
                 The projects are in the builder's own list, so they show in Built-in mode only."
            }
            false => "The demo data is already there. Nothing was changed.",
        },
        Some("remove") => match store.remove_demo_data().await? {
            true => "The demo data was removed.",
            false => "There is no demo data.",
        },
        _ => return Err("Use: cargo run -- demo-data add, or demo-data remove".into()),
    };
    println!("{}: {done}", builder.name);
    Ok(())
}

/// Adds a platform admin, or gives an existing one a new password. Only somebody with
/// access to the server can run this.
async fn create_admin() -> Result<(), Box<dyn Error>> {
    let public_url = public_url()?;
    let database = open_database().await?;
    print!("Email: ");
    io::stdout().flush()?;
    let mut email = String::new();
    io::stdin().read_line(&mut email)?;
    let email = users::check_email(&email).ok_or("Email must look like name@example.com.")?;

    println!(
        "The password needs at least {} characters.",
        users::MIN_PASSWORD
    );
    let password = rpassword::prompt_password("Password (it is not shown): ")?;
    users::check_password(&password, &email)?;
    if rpassword::prompt_password("The same password again: ")? != password {
        return Err("The two passwords are not the same. Nothing was saved.".into());
    }
    let admin = NewUser {
        name: "Platform admin".to_string(),
        email,
        password_hash: users::hash_password(&password).await?,
    };
    if !database.save_admin(&admin).await? {
        return Err("This email address belongs to a builder's user. Use another one.".into());
    }
    println!("Saved. Log in at {public_url}/login");
    Ok(())
}

/// A setting from .env, or `default` if it is missing or blank.
fn setting(name: &str, default: &str) -> String {
    let value = std::env::var(name).unwrap_or_default();
    match value.trim() {
        "" => default.to_string(),
        value => value.to_string(),
    }
}

/// The website's address that buyers use.
fn public_url() -> Result<String, String> {
    address::public_url(&setting("PUBLIC_URL", DEFAULT_PUBLIC_URL))
}

fn dev_mode() -> Result<bool, String> {
    match setting("DEV_MODE", "off").to_lowercase().as_str() {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        _ => Err("DEV_MODE must be on or off.".to_string()),
    }
}

/// The database with both fake builders, and what is needed to reach a CRM.
async fn prepare() -> Result<(Database, CrmAccess), Box<dyn Error>> {
    let access = CrmAccess {
        client: Crm::new(dev_mode()?)?,
        master_key: MasterKey::new(&setting("MASTER_KEY", ""))?,
    };
    let database = open_database().await?;
    database.seed().await?;

    let first = Connector::new(
        database.builder(FIRST_BUILDER_ID),
        access.clone(),
        india_now,
    );
    if first.import_key(&setting("CRM_API_KEY", "")).await? {
        println!("The CRM key of Demo Homes is now saved encrypted in the database.");
        println!("You can remove CRM_API_KEY from .env.");
    }
    Ok((database, access))
}

/// The terminal chat is always a buyer of the first builder, Demo Homes.
async fn chat() -> Result<(), Box<dyn Error>> {
    let model = AiService::from_env()?;
    let (database, access) = prepare().await?;
    let store = database.builder(FIRST_BUILDER_ID);
    let model = Counted::new(model, store.clone(), india_now);
    let store = Connector::new(store, access, india_now);

    let settings = store.settings().await?;
    let toolbox = Toolbox {
        store,
        lead_id: FAKE_LEAD_ID,
    };
    let mut agent = Agent::load(model, toolbox, india_now).await?;

    println!(
        "{} AI assistant (you are chatting with an AI).",
        settings.builder_name
    );
    println!("Type a buyer message, or \"exit\" to stop.");

    loop {
        print!("Buyer: ");
        io::stdout().flush()?;

        let mut line = String::new();
        let bytes_read = io::stdin().read_line(&mut line)?;
        let message = line.trim();

        // Zero bytes means the input was closed, e.g. with Ctrl+D.
        if bytes_read == 0 || message.eq_ignore_ascii_case("exit") {
            println!("Goodbye!");
            return Ok(());
        }
        if message.is_empty() {
            continue;
        }

        match agent.handle(message, None).await {
            Ok(reply) => {
                println!("AI: {}", reply.text);
                for card in reply.cards {
                    println!("  [{card}]");
                }
            }
            // Keep the chat open, so the message can be sent again.
            Err(error) => eprintln!("Error: {error}"),
        }
    }
}

async fn serve_web() -> Result<(), Box<dyn Error>> {
    // First the settings, so a wrong one changes nothing.
    let (address, online) = online::listen_on(&setting("PORT", ""))?;
    let proxy = Proxy::new(&setting("TRUSTED_PROXY", ""))?;
    if online {
        let (url, key) = (setting("PUBLIC_URL", ""), setting("MASTER_KEY", ""));
        online::check_settings(&url, &key, dev_mode()?)?;
        online::log_only_the_place_of_a_crash();
    }
    let public_url = public_url()?;

    let model = AiService::from_env()?;
    let ai = model.status();
    let (database, access) = prepare().await?;
    let no_master_key = access.master_key.is_none();
    let dev_mode = access.client.dev_mode();
    let has_admin = database.has_admin().await?;
    let builders = database.builders().await?;

    let app = App::new(
        database,
        model,
        access,
        india_now,
        public_url.clone(),
        proxy,
        Frontend::load(Path::new(frontend::FOLDER)),
    );
    let has_frontend = app.frontend.is_built();
    let router = web::router(app.clone());
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|error| format!("Could not start on {address}: {error}"))?;

    if online {
        println!("Online at {public_url}, listening on {address}");
        if proxy == Proxy::ThisComputer {
            println!("TRUSTED_PROXY is not set, so all visitors may look like one address.");
            println!("On Railway, set it to railway. Otherwise one person can block the login.");
        }
    } else {
        for builder in builders {
            println!(
                "Chat of {}: {DEFAULT_PUBLIC_URL}/c/{}",
                builder.name, builder.slug
            );
        }
        println!("Log in: {DEFAULT_PUBLIC_URL}/login");
    }
    println!("AI: {}, model {}", ai.provider.name(), ai.model);
    if !has_frontend {
        println!("The new pages are not built, so the old ones are shown. Build them with:");
        println!("  npm --prefix frontend ci && npm --prefix frontend run build");
    }
    if !has_admin {
        let program = if online { "lead-agent" } else { "cargo run --" };
        println!("Nobody can add builders yet. Run: {program} create-admin");
    }
    if no_master_key {
        println!("MASTER_KEY is not set, so CRM keys can't be saved or used.");
    }
    if dev_mode {
        println!("DEV_MODE is on: a CRM on this computer is allowed. Never use it for real.");
    }
    println!("Press Ctrl+C to stop.");
    // Copies properties and sends waiting changes, for builders in Connected mode.
    tokio::spawn(app.work());
    online::serve(
        listener,
        router,
        online::stop_signal(),
        online::TIME_TO_FINISH,
    )
    .await?;
    Ok(())
}

/// A separate app for testing: its own port, database and key.
async fn serve_fake_crm() -> Result<(), Box<dyn Error>> {
    let url = setting("FAKE_CRM_DATABASE_URL", DEFAULT_FAKE_CRM_DATABASE_URL);
    let crm = FakeCrm::open(&url, &setting("FAKE_CRM_API_KEY", "")).await?;
    let listener = tokio::net::TcpListener::bind(FAKE_CRM_ADDRESS)
        .await
        .map_err(|error| format!("Could not start on {FAKE_CRM_ADDRESS}: {error}"))?;

    println!("Fake CRM for testing: http://localhost:4000");
    println!("CRM address for the Connection page: http://localhost:4000/api");
    println!("Press Ctrl+C to stop.");
    axum::serve(listener, fake_crm::router(crm)).await?;
    Ok(())
}

/// India is UTC+5:30 all year, so a fixed offset is enough.
fn india_now() -> NaiveDateTime {
    let india = FixedOffset::east_opt(5 * 3600 + 30 * 60).expect("a valid offset");
    Utc::now().with_timezone(&india).naive_local()
}

fn load_env() -> Result<(), Box<dyn Error>> {
    match dotenvy::dotenv() {
        Ok(_) => Ok(()),
        // No .env file is fine here: from_env() reports whichever setting is missing.
        Err(error) if error.not_found() => Ok(()),
        // Don't print dotenvy's own error: it can contain the line with the key.
        Err(_) => Err("Could not read .env. Each line should look like NAME=value.".into()),
    }
}
