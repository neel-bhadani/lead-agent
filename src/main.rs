mod agent;
mod llm;
mod projects;
mod report;
mod sqlite;
mod store;
mod tools;

use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;

use chrono::{FixedOffset, NaiveDateTime, Utc};

use agent::Agent;
use llm::Gemini;
use sqlite::SqliteStore;
use store::{FAKE_LEAD_ID, LeadStore};
use tools::Toolbox;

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
        Some(_) => Err("Unknown command. Use: cargo run, or cargo run -- report".into()),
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

    let toolbox = Toolbox {
        store,
        lead_id: FAKE_LEAD_ID,
    };
    let mut agent = Agent::load(model, toolbox, india_now).await?;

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

        match agent.handle(message).await {
            Ok(reply) => println!("AI: {reply}"),
            // Keep the chat open, so the message can be sent again.
            Err(error) => eprintln!("Error: {error}"),
        }
    }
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
