//! The tools the AI may ask for. The rules live here, in code, so a mistake by
//! the AI can't book a wrong visit or touch another lead.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::{Value, json};

use crate::cards::Card;
use crate::llm::{Tool, ToolCall, ToolResult};
use crate::store::{Contact, Lead, LeadStore, NewAlert, Requirements, StoreError, Visit};

const MAX_BHK: u64 = 10;
/// 100 crore. A bigger number usually means the AI sent rupees instead of lakh.
const MAX_BUDGET_LAKH: u64 = 10_000;
const MAX_NAME_CHARS: usize = 100;
const FIRST_VISIT: NaiveTime = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
const LAST_VISIT: NaiveTime = NaiveTime::from_hms_opt(18, 0, 0).unwrap();

/// Sent by our code with every booking, never by the AI.
pub const VISIT_BOOKED: &str = "visit_booked";
/// A fixed list, so "once per reason" still works when the AI words things differently.
const ALERT_REASONS: [&str; 7] = [
    "wants_person",
    "negotiate_price",
    "upset",
    "loan_question",
    "legal_question",
    "change_visit",
    "other_question",
];

/// A tool that worked: a short note for the [tool] line and the data for the AI.
struct Success {
    note: String,
    output: Value,
    cards: Vec<Card>,
}

impl Success {
    fn new(note: &str, output: Value) -> Self {
        Self {
            note: note.to_string(),
            output,
            cards: vec![],
        }
    }
}

/// Runs tools for one lead. Our code picks the lead; no tool accepts a lead id.
pub struct Toolbox<S> {
    pub store: S,
    pub lead_id: u32,
}

impl<S: LeadStore> Toolbox<S> {
    /// Runs the tool the AI asked for. A mistake by the AI becomes an error it
    /// can read and fix, not a crash. Also returns cards to show the buyer.
    pub async fn run(&self, call: ToolCall, now: NaiveDateTime) -> (ToolResult, Vec<Card>) {
        let result = match call.name.as_str() {
            "get_lead" => self.get_lead(now).await,
            "search_projects" => self.search(&call.args).await,
            "save_requirements" => self.save_requirements(&call.args).await,
            "save_contact" => self.save_contact(&call.args).await,
            "propose_site_visit" => self.propose_site_visit(&call.args, now).await,
            "book_site_visit" => self.book_site_visit(now).await,
            "alert_human" => self.alert_human(&call.args, now).await,
            _ => Err("There is no tool with that name.".to_string()),
        };

        println!("{}", log_line(self.lead_id, &call.name, &result));

        let (output, cards) = match result {
            Ok(success) => (success.output, success.cards),
            Err(message) => (json!({ "error": message }), vec![]),
        };
        let result = ToolResult {
            id: call.id,
            name: call.name,
            output,
        };
        (result, cards)
    }

    pub async fn lead(&self) -> Result<Lead, StoreError> {
        self.store
            .lead(self.lead_id)
            .await?
            .ok_or(StoreError("the lead was not found".to_string()))
    }

    async fn get_lead(&self, now: NaiveDateTime) -> Result<Success, String> {
        let lead = self.lead().await.map_err(database_error)?;
        Ok(Success::new("found", lead_json(&lead, now)))
    }

    async fn search(&self, args: &Value) -> Result<Success, String> {
        let area = parse_area(&args["area"])?;
        let bhk = parse_bhk(&args["bhk"])?;
        let max_price_lakh = parse_budget(&args["max_price_lakh"])?;

        let matches = self
            .store
            .search_projects(&area, bhk, max_price_lakh)
            .await
            .map_err(database_error)?;
        let note = match matches.len() {
            1 => "1 match".to_string(),
            count => format!("{count} matches"),
        };

        Ok(Success {
            note,
            cards: matches.iter().map(Card::property).collect(),
            output: json!({ "matches": matches }),
        })
    }

    async fn save_requirements(&self, args: &Value) -> Result<Success, String> {
        // Check everything first, so one wrong field means nothing is saved.
        let area = optional(&args["area"], parse_area)?;
        let bhk = optional(&args["bhk"], parse_bhk)?;
        let max_price_lakh = optional(&args["max_price_lakh"], parse_budget)?;

        if area.is_none() && bhk.is_none() && max_price_lakh.is_none() {
            return Err("Give at least one of area, bhk or max_price_lakh.".to_string());
        }

        // A new value replaces the old one. A missing value keeps the old one.
        let old = self.lead().await.map_err(database_error)?.requirements;
        let wants = Requirements {
            area: area.or(old.area),
            bhk: bhk.or(old.bhk),
            max_price_lakh: max_price_lakh.or(old.max_price_lakh),
        };
        self.store
            .save_requirements(self.lead_id, &wants)
            .await
            .map_err(database_error)?;

        Ok(Success::new(
            "saved",
            json!({ "saved_requirements": wants }),
        ))
    }

    /// Never says if another lead has the same phone, and never looks for one:
    /// a phone number is not proof of who is writing.
    async fn save_contact(&self, args: &Value) -> Result<Success, String> {
        let name = optional(&args["name"], parse_name)?;
        let phone = optional(&args["phone"], parse_phone)?;
        if name.is_none() && phone.is_none() {
            return Err("Give at least one of name or phone.".to_string());
        }

        let old = self.lead().await.map_err(database_error)?.contact;
        let contact = Contact {
            name: name.or(old.name),
            phone: phone.or(old.phone),
        };
        self.store
            .save_contact(self.lead_id, &contact)
            .await
            .map_err(database_error)?;

        Ok(Success::new("saved", json!({ "saved_contact": contact })))
    }

    /// Checks the details and saves them for the buyer to confirm. Books nothing.
    async fn propose_site_visit(
        &self,
        args: &Value,
        now: NaiveDateTime,
    ) -> Result<Success, String> {
        let wanted = args["project_name"].as_str().unwrap_or_default().trim();
        let project = self
            .store
            .find_project(wanted)
            .await
            .map_err(database_error)?
            .ok_or("There is no project with that name. Use an exact name from search_projects.")?;

        let date = args["date"]
            .as_str()
            .and_then(|text| NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok())
            .ok_or("date must look like 2026-01-31 (YYYY-MM-DD).")?;
        let time = args["time"]
            .as_str()
            .and_then(|text| NaiveTime::parse_from_str(text.trim(), "%H:%M").ok())
            .ok_or("time must look like 16:30 (24-hour HH:MM).")?;
        let visit = Visit {
            project_name: project.name,
            date,
            time,
        };

        let lead = self.lead().await.map_err(database_error)?;
        check_visit(&visit, &lead, now)?;
        self.store
            .propose_visit(self.lead_id, &visit, now)
            .await
            .map_err(database_error)?;

        Ok(Success::new(
            "waiting for the buyer",
            json!({
                "pending_visit": visit_json(&visit),
                "contact_saved": has_contact(&lead),
                "status": "NOT booked yet. Tell the buyer these details and ask them to confirm."
            }),
        ))
    }

    /// Books the pending visit. It takes no inputs, so the AI can't change the
    /// details the buyer saw.
    async fn book_site_visit(&self, now: NaiveDateTime) -> Result<Success, String> {
        let lead = self.lead().await.map_err(database_error)?;
        let pending = lead.pending_visit(now).ok_or(
            "Not booked: no visit is waiting for a yes, or it is over 24 hours old. \
             Use propose_site_visit first.",
        )?;
        if !pending.answered {
            return Err(
                "Not booked: the buyer has not answered yet. Tell them the pending details, \
                 ask them to confirm and wait for their next message."
                    .to_string(),
            );
        }
        if !has_contact(&lead) {
            return Err(
                "Not booked: the buyer's name and phone are both needed. Ask for what is \
                 missing, use save_contact, then book again."
                    .to_string(),
            );
        }
        let visit = &pending.visit;
        // Check again, because a day may have passed since the proposal.
        check_visit(visit, &lead, now)?;

        let alert = NewAlert {
            reason: VISIT_BOOKED.to_string(),
            summary: visit_text(visit),
            created_at: now,
        };
        let booked = self
            .store
            .book_visit(self.lead_id, visit, &alert)
            .await
            .map_err(database_error)?;
        if !booked {
            // The check above normally catches this. The database rule is the safety net.
            return Err("Not booked again: this visit is already booked.".to_string());
        }
        println!("{}", alert_line(self.lead_id, &alert));

        Ok(Success::new(
            "booked",
            json!({
                "booked": visit_json(visit),
                "status": "The salesperson has been told about this visit."
            }),
        ))
    }

    async fn alert_human(&self, args: &Value, now: NaiveDateTime) -> Result<Success, String> {
        let reason = args["reason"].as_str().unwrap_or_default();
        if !ALERT_REASONS.contains(&reason) {
            return Err(format!(
                "reason must be one of: {}. Bookings are alerted automatically.",
                ALERT_REASONS.join(", ")
            ));
        }
        let summary = one_line(args["summary"].as_str().unwrap_or_default());
        if summary.is_empty() {
            return Err("summary must say what the salesperson needs to know.".to_string());
        }

        let lead = self.lead().await.map_err(database_error)?;
        // Once an alert is marked as done, the same reason may alert again.
        if lead
            .alerts
            .iter()
            .any(|a| a.reason == reason && a.done_at.is_none())
        {
            return Ok(Success::new(
                "already alerted",
                json!({ "status": "The salesperson was already told about this." }),
            ));
        }

        let alert = NewAlert {
            reason: reason.to_string(),
            summary,
            created_at: now,
        };
        self.store
            .add_alert(self.lead_id, &alert)
            .await
            .map_err(database_error)?;
        println!("{}", alert_line(self.lead_id, &alert));

        Ok(Success::new(
            "alerted",
            json!({ "status": "The salesperson has been told." }),
        ))
    }
}

/// The rules for any visit, used both when it is proposed and when it is booked.
fn check_visit(visit: &Visit, lead: &Lead, now: NaiveDateTime) -> Result<(), String> {
    let today = now.date();
    if visit.date <= today {
        return Err(format!("date must be after today ({today})."));
    }
    if !(FIRST_VISIT..=LAST_VISIT).contains(&visit.time) {
        return Err("time must be between 10:00 and 18:00.".to_string());
    }
    // Visits that already happened don't count, so the buyer can go again.
    let existing = lead
        .visits
        .iter()
        .find(|v| v.project_name == visit.project_name && v.date >= today);
    match existing {
        Some(visit) => Err(format!(
            "Not booked again: this buyer already has a visit: {}. \
             To change it, use alert_human with reason change_visit.",
            visit_text(visit)
        )),
        None => Ok(()),
    }
}

fn has_contact(lead: &Lead) -> bool {
    lead.contact.name.is_some() && lead.contact.phone.is_some()
}

/// Shows us the real problem, but gives the AI only a simple message.
fn database_error(error: StoreError) -> String {
    eprintln!("{error}");
    "The database is not working right now, so this was not done.".to_string()
}

/// Everything saved about the lead, for the AI to read.
pub fn lead_json(lead: &Lead, now: NaiveDateTime) -> Value {
    let visits: Vec<Value> = lead.visits.iter().map(visit_json).collect();
    let alerts: Vec<&str> = lead
        .alerts
        .iter()
        .filter(|a| a.done_at.is_none())
        .map(|a| a.reason.as_str())
        .collect();

    json!({
        "contact": lead.contact,
        "requirements": lead.requirements,
        "booked_visits": visits,
        "pending_visit": lead.pending_visit(now).map(|p| visit_json(&p.visit)),
        "alerts_sent": alerts
    })
}

/// Describes the tools to the AI. The AI never runs them, it only asks us to.
pub fn definitions() -> Vec<Tool> {
    let area = json!({ "type": "string", "description": "Area name, e.g. Baner" });
    let bhk = json!({ "type": "integer", "description": "Number of bedrooms, e.g. 2" });
    let max_price_lakh = json!({
        "type": "integer",
        "description": "Maximum budget in lakh rupees, e.g. 90. 1 crore is 100."
    });

    vec![
        Tool {
            name: "get_lead",
            description: "Get the current buyer's contact details, saved requirements, visits and alerts.",
            parameters: None,
        },
        Tool {
            name: "search_projects",
            description: "Find projects in one area with an exact BHK, at or below a maximum \
                price. Use only when the buyer's area, BHK and budget are all known.",
            parameters: Some(json!({
                "type": "object",
                "properties": { "area": area, "bhk": bhk, "max_price_lakh": max_price_lakh },
                "required": ["area", "bhk", "max_price_lakh"]
            })),
        },
        Tool {
            name: "save_requirements",
            description: "Save what the buyer has told you. Send only the details they gave; \
                the others keep their saved values.",
            parameters: Some(json!({
                "type": "object",
                "properties": { "area": area, "bhk": bhk, "max_price_lakh": max_price_lakh }
            })),
        },
        Tool {
            name: "save_contact",
            description: "Save the buyer's own name and phone, exactly as they gave them. Send \
                only what they gave; the other keeps its saved value. Never make one up.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "The buyer's name" },
                    "phone": {
                        "type": "string",
                        "description": "Phone number. +91 is added if there is no country code."
                    }
                }
            })),
        },
        Tool {
            name: "propose_site_visit",
            description: "Check a site visit and save it for the buyer to confirm. This does not \
                book it. Use it again for any change of project, date or time.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "project_name": {
                        "type": "string",
                        "description": "Exact project name from search_projects"
                    },
                    "date": { "type": "string", "description": "A date after today, as YYYY-MM-DD" },
                    "time": {
                        "type": "string",
                        "description": "24-hour HH:MM, from 10:00 to 18:00"
                    }
                },
                "required": ["project_name", "date", "time"]
            })),
        },
        Tool {
            name: "book_site_visit",
            description: "Book the pending visit, exactly as proposed. Use only after the buyer \
                said yes to it in a later message and their name and phone are saved.",
            parameters: None,
        },
        Tool {
            name: "alert_human",
            description: "Tell a salesperson to take over or follow up with this buyer.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "enum": ALERT_REASONS,
                        "description": "Use other_question for anything the tools can't answer"
                    },
                    "summary": {
                        "type": "string",
                        "description": "One or two sentences on what the buyer wants"
                    }
                },
                "required": ["reason", "summary"]
            })),
        },
    ]
}

/// Has no inputs from the AI, because they could contain a name or phone number.
fn log_line(lead_id: u32, tool: &str, result: &Result<Success, String>) -> String {
    let outcome = match result {
        Ok(success) => success.note.clone(),
        Err(message) => format!("error: {message}"),
    };
    // The AI can ask for a tool that doesn't exist, so its name isn't trusted either.
    let known = definitions().iter().any(|t| t.name == tool);
    let tool = if known { tool } else { "unknown tool" };
    format!("[tool] Lead {lead_id}: {tool} -> {outcome}")
}

/// Leaves out the summary, because the AI may put a name or phone in it.
/// The full alert is on the dashboard.
fn alert_line(lead_id: u32, alert: &NewAlert) -> String {
    format!("[ALERT] Lead {lead_id} | {}", alert.reason)
}

/// Puts text on one line, so a message can't fake an extra [ALERT] or [tool] line.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn visit_text(visit: &Visit) -> String {
    format!(
        "{} on {} at {}",
        visit.project_name,
        long_date(visit.date),
        visit.time.format("%H:%M")
    )
}

fn visit_json(visit: &Visit) -> Value {
    json!({
        "project_name": visit.project_name,
        "date": long_date(visit.date),
        "time": visit.time.format("%H:%M").to_string()
    })
}

/// Includes the weekday, e.g. "Wednesday, 23 December 2026".
pub fn long_date(date: NaiveDate) -> String {
    date.format("%A, %-d %B %Y").to_string()
}

/// Runs the check only if the AI sent a value.
fn optional<T>(value: &Value, parse: fn(&Value) -> Result<T, String>) -> Result<Option<T>, String> {
    if value.is_null() {
        Ok(None)
    } else {
        parse(value).map(Some)
    }
}

fn parse_name(value: &Value) -> Result<String, String> {
    let name = one_line(value.as_str().unwrap_or_default());
    if name.chars().any(char::is_alphabetic) && name.chars().count() <= MAX_NAME_CHARS {
        Ok(name)
    } else {
        Err("name must be the buyer's real name.".to_string())
    }
}

/// Accepts the usual ways to write a number and returns one format, such as
/// +919800000000. Without a country code it must be an Indian mobile number.
fn parse_phone(value: &Value) -> Result<String, String> {
    let error =
        "phone must be a 10-digit Indian mobile number, or start with + and a country code.";

    let text: String = value
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_whitespace() && !"-().".contains(*c))
        .collect();
    let (international, digits) = match text.strip_prefix('+').or(text.strip_prefix("00")) {
        Some(digits) => (true, digits),
        None => (false, text.as_str()),
    };
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(error.to_string());
    }

    let local = match (international, digits.len()) {
        (_, 12) if digits.starts_with("91") => &digits[2..],
        (true, _) if digits.starts_with("91") => return Err(error.to_string()),
        (true, 8..=15) if !digits.starts_with('0') => return Ok(format!("+{digits}")),
        (false, 11) if digits.starts_with('0') => &digits[1..],
        (false, 10) => digits,
        _ => return Err(error.to_string()),
    };
    // Indian mobile numbers start with 6, 7, 8 or 9.
    if local.starts_with(['6', '7', '8', '9']) {
        Ok(format!("+91{local}"))
    } else {
        Err(error.to_string())
    }
}

fn parse_area(value: &Value) -> Result<String, String> {
    match value.as_str().map(str::trim) {
        Some(area) if !area.is_empty() => Ok(area.to_string()),
        _ => Err("area must be a non-empty area name.".to_string()),
    }
}

fn parse_bhk(value: &Value) -> Result<u8, String> {
    whole_number(value)
        .filter(|n| (1..=MAX_BHK).contains(n))
        .map(|n| n as u8) // safe: checked to be 10 or less
        .ok_or(format!("bhk must be a whole number from 1 to {MAX_BHK}."))
}

fn parse_budget(value: &Value) -> Result<u32, String> {
    whole_number(value)
        .filter(|n| (1..=MAX_BUDGET_LAKH).contains(n))
        .map(|n| n as u32) // safe: checked to be 10,000 or less
        .ok_or(format!(
            "max_price_lakh must be a whole number from 1 to {MAX_BUDGET_LAKH}, \
             in lakh rupees (1 crore = 100 lakh)."
        ))
}

/// Accepts 2 and also 2.0, because JSON does not separate whole numbers from decimals.
fn whole_number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|n| *n >= 0.0 && n.fract() == 0.0)
            .map(|n| n as u64)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_values_are_rejected() {
        for area in [json!(null), json!(" "), json!(5)] {
            assert!(parse_area(&area).is_err(), "accepted {area}");
        }
        for bhk in [json!(null), json!("two"), json!(0), json!(2.5), json!(11)] {
            assert!(parse_bhk(&bhk).is_err(), "accepted {bhk}");
        }
        for budget in [json!(null), json!(-90), json!(0), json!(9_000_000)] {
            assert!(parse_budget(&budget).is_err(), "accepted {budget}");
        }
        assert_eq!(parse_bhk(&json!(2.0)), Ok(2));
        assert_eq!(parse_budget(&json!(90)), Ok(90));
    }

    #[test]
    fn phones_are_saved_in_one_format() {
        for phone in [
            "9800000000",
            "98000 00000",
            "098000-00000",
            "919800000000",
            "+91 (98000) 00000",
            "0091 9800000000",
        ] {
            assert_eq!(parse_phone(&json!(phone)), Ok("+919800000000".to_string()));
        }
        assert_eq!(
            parse_phone(&json!("+44 7700 900000")),
            Ok("+447700900000".to_string())
        );
    }

    #[test]
    fn wrong_phones_and_names_are_rejected() {
        for phone in [
            "",
            "12345",
            "1234567890",
            "98000000001",
            "+91 12345 67890",
            "+91 98000",
            "call me",
            "+",
            "९८०००००००0",
            "+0123456789",
        ] {
            assert!(parse_phone(&json!(phone)).is_err(), "accepted {phone}");
        }
        assert!(parse_phone(&json!(null)).is_err());
        for name in ["", "  ", "12345", &"a".repeat(101)] {
            assert!(parse_name(&json!(name)).is_err(), "accepted {name}");
        }
        assert_eq!(
            parse_name(&json!(" Asha \n Test ")),
            Ok("Asha Test".to_string())
        );
        assert_eq!(parse_name(&json!("आशा")), Ok("आशा".to_string()));
    }

    #[test]
    fn terminal_lines_have_no_details_from_the_chat() {
        let found = Ok(Success::new("1 match", json!({ "name": "Asha" })));
        assert_eq!(
            log_line(5, "search_projects", &found),
            "[tool] Lead 5: search_projects -> 1 match"
        );
        assert_eq!(
            log_line(5, "Asha 9800000000", &Err("bad".to_string())),
            "[tool] Lead 5: unknown tool -> error: bad"
        );

        let alert = NewAlert {
            reason: "upset".to_string(),
            summary: "Call Asha on 9800000000.".to_string(),
            created_at: "2026-12-22T14:30:00".parse().unwrap(),
        };
        assert_eq!(alert_line(5, &alert), "[ALERT] Lead 5 | upset");
    }
}
