mod agent;
mod cards;
mod chat;
mod dashboard;
mod form;
mod llm;
mod projects;
mod properties_page;
mod report;
mod settings;
mod settings_page;
mod sqlite;
mod store;
mod token;
mod tools;
mod web;

use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;

use chrono::{FixedOffset, NaiveDateTime, Utc};

use agent::Agent;
use chat::ChatService;
use dashboard::Dashboard;
use llm::Gemini;
use sqlite::SqliteStore;
use store::{FAKE_LEAD_ID, LeadStore, SettingsStore};
use tools::Toolbox;

/// Only this computer can connect directly. Codespaces forwards the port for us.
const WEB_ADDRESS: &str = "127.0.0.1:3000";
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
        Some("report") => {
            let leads = open_database().await?.all_leads().await?;
            println!("{}", report::report(&leads));
            Ok(())
        }
        Some("web") => serve_web().await,
        Some(_) => {
            Err("Unknown command. Use: cargo run, cargo run -- web, or cargo run -- report".into())
        }
    }
}

async fn open_database() -> Result<SqliteStore, Box<dyn Error>> {
    let url = std::env::var("DATABASE_URL").unwrap_or_default();
    let url = match url.trim() {
        "" => DEFAULT_DATABASE_URL,
        url => url,
    };
    Ok(SqliteStore::open(url).await?)
}

async fn chat() -> Result<(), Box<dyn Error>> {
    let model = Gemini::from_env()?;
    let store = open_database().await?;
    store.seed().await?;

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
    let model = Gemini::from_env()?;
    let store = open_database().await?;
    // This also keeps lead 1 for the terminal chat, so no web visitor can get it.
    store.seed().await?;

    let password = std::env::var("DASHBOARD_PASSWORD").ok();
    let dashboard = Dashboard::new(password.as_deref());
    let dashboard_note = match &dashboard {
        Some(_) => "http://localhost:3000/dashboard",
        None => "off (set DASHBOARD_PASSWORD in .env to turn it on)",
    };

    let app = web::router(ChatService::new(model, store, india_now), dashboard);
    let listener = tokio::net::TcpListener::bind(WEB_ADDRESS)
        .await
        .map_err(|error| format!("Could not start on {WEB_ADDRESS}: {error}"))?;

    println!("Chat: http://localhost:3000");
    println!("Dashboard: {dashboard_note}");
    println!("Press Ctrl+C to stop.");
    axum::serve(listener, app).await?;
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
