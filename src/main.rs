mod agent;
mod llm;
mod projects;

use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;

use agent::Agent;
use llm::Gemini;
use projects::fake_projects;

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
    let mut agent = Agent::new(Gemini::from_env()?, fake_projects());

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

fn load_env() -> Result<(), Box<dyn Error>> {
    match dotenvy::dotenv() {
        Ok(_) => Ok(()),
        // No .env file is fine here: from_env() reports whichever setting is missing.
        Err(error) if error.not_found() => Ok(()),
        // Don't print dotenvy's own error: it can contain the line with the key.
        Err(_) => Err("Could not read .env. Each line should look like NAME=value.".into()),
    }
}
