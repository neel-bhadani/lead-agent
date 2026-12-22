mod llm;
#[allow(dead_code)] // The agent starts using search_projects in step 3.
mod projects;

use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;

use llm::{ChatModel, Gemini};

const SYSTEM_INSTRUCTION: &str = "\
You are a polite real estate assistant for a small agency in India. \
Reply in 2-3 short sentences. \
Ask only one question at a time. \
You want to learn the buyer's budget, preferred area and BHK. \
Never invent projects or prices. You have no project list yet, so if asked \
about specific projects or prices, say you will need to check. \
Never ask about caste or religion.";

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
    let model = Gemini::from_env()?;

    print!("Buyer: ");
    io::stdout().flush()?;
    let mut message = String::new();
    io::stdin().read_line(&mut message)?;
    let message = message.trim();

    if message.is_empty() {
        return Err("Please type a message.".into());
    }

    let reply = model.reply(SYSTEM_INSTRUCTION, message).await?;
    println!("AI: {reply}");

    Ok(())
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
