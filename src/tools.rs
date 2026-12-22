//! The tools the AI may ask for. The rules live here, in code, so a mistake by
//! the AI can't book a wrong visit or touch another lead.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::{Value, json};

use crate::llm::{Tool, ToolCall, ToolResult};
use crate::store::{Alert, Lead, LeadStore, Requirements, StoreError, Visit};

const MAX_BHK: u64 = 10;
/// 100 crore. A bigger number usually means the AI sent rupees instead of lakh.
const MAX_BUDGET_LAKH: u64 = 10_000;
const FIRST_VISIT: NaiveTime = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
const LAST_VISIT: NaiveTime = NaiveTime::from_hms_opt(18, 0, 0).unwrap();

/// Sent by our code with every booking, never by the AI.
const VISIT_BOOKED: &str = "visit_booked";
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
}

/// Runs tools for one lead. Our code picks the lead; no tool accepts a lead id.
pub struct Toolbox<S> {
    pub store: S,
    pub lead_id: u32,
}

impl<S: LeadStore> Toolbox<S> {
    /// Runs the tool the AI asked for. A mistake by the AI becomes an error it
    /// can read and fix, not a crash.
    pub async fn run(&self, call: ToolCall, now: NaiveDateTime) -> ToolResult {
        let result = match call.name.as_str() {
            "get_lead" => self.get_lead().await,
            "search_projects" => self.search(&call.args).await,
            "save_requirements" => self.save_requirements(&call.args).await,
            "book_site_visit" => self.book_site_visit(&call.args, now).await,
            "alert_human" => self.alert_human(&call.args, now).await,
            name => Err(format!("There is no tool called '{name}'.")),
        };

        println!("{}", log_line(&call, &result));

        ToolResult {
            id: call.id,
            name: call.name,
            output: match result {
                Ok(success) => success.output,
                Err(message) => json!({ "error": message }),
            },
        }
    }

    pub async fn lead(&self) -> Result<Lead, StoreError> {
        self.store
            .lead(self.lead_id)
            .await?
            .ok_or(StoreError("the lead was not found".to_string()))
    }

    async fn get_lead(&self) -> Result<Success, String> {
        let lead = self.lead().await.map_err(database_error)?;

        Ok(Success {
            note: lead.name.clone(),
            output: lead_json(&lead),
        })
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

        Ok(Success {
            note: "saved".to_string(),
            output: json!({ "saved_requirements": wants }),
        })
    }

    async fn book_site_visit(&self, args: &Value, now: NaiveDateTime) -> Result<Success, String> {
        let today = now.date();
        let wanted = args["project_name"].as_str().unwrap_or_default().trim();
        let project = self
            .store
            .find_project(wanted)
            .await
            .map_err(database_error)?
            .ok_or(format!(
                "There is no project called '{wanted}'. Use an exact name from search_projects."
            ))?;

        let date = args["date"]
            .as_str()
            .and_then(|text| NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok())
            .ok_or("date must look like 2026-01-31 (YYYY-MM-DD).")?;
        if date <= today {
            return Err(format!("date must be after today ({today})."));
        }

        let time = args["time"]
            .as_str()
            .and_then(|text| NaiveTime::parse_from_str(text.trim(), "%H:%M").ok())
            .ok_or("time must look like 16:30 (24-hour HH:MM).")?;
        if !(FIRST_VISIT..=LAST_VISIT).contains(&time) {
            return Err("time must be between 10:00 and 18:00.".to_string());
        }

        // Visits that already happened don't count, so the buyer can go again.
        let lead = self.lead().await.map_err(database_error)?;
        let existing = lead
            .visits
            .iter()
            .find(|v| v.project_name == project.name && v.date >= today);
        if let Some(visit) = existing {
            return Err(format!(
                "Not booked again: this buyer already has a visit: {}. \
                 To change it, use alert_human with reason change_visit.",
                visit_text(visit)
            ));
        }

        let visit = Visit {
            project_name: project.name,
            date,
            time,
        };
        let alert = Alert {
            reason: VISIT_BOOKED.to_string(),
            summary: visit_text(&visit),
            created_at: now,
        };
        let booked = self
            .store
            .book_visit(self.lead_id, &visit, &alert)
            .await
            .map_err(database_error)?;
        if !booked {
            // The check above normally catches this. The database rule is the safety net.
            return Err("Not booked again: this visit is already booked.".to_string());
        }
        println!("{}", alert_line(&lead.name, &alert));

        Ok(Success {
            note: "booked".to_string(),
            output: json!({
                "booked": visit_json(&visit),
                "status": "The salesperson has been told about this visit."
            }),
        })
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
        if lead.alerts.iter().any(|a| a.reason == reason) {
            return Ok(Success {
                note: "already alerted".to_string(),
                output: json!({ "status": "The salesperson was already told about this." }),
            });
        }

        let alert = Alert {
            reason: reason.to_string(),
            summary,
            created_at: now,
        };
        self.store
            .add_alert(self.lead_id, &alert)
            .await
            .map_err(database_error)?;
        println!("{}", alert_line(&lead.name, &alert));

        Ok(Success {
            note: "alerted".to_string(),
            output: json!({ "status": "The salesperson has been told." }),
        })
    }
}

/// Shows us the real problem, but gives the AI only a simple message.
fn database_error(error: StoreError) -> String {
    eprintln!("{error}");
    "The database is not working right now, so this was not done.".to_string()
}

/// Everything saved about the lead, for the AI to read.
pub fn lead_json(lead: &Lead) -> Value {
    let visits: Vec<Value> = lead.visits.iter().map(visit_json).collect();
    let alerts: Vec<&str> = lead.alerts.iter().map(|a| a.reason.as_str()).collect();

    json!({
        "name": lead.name,
        "requirements": lead.requirements,
        "booked_visits": visits,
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
            description: "Get the current buyer's name, saved requirements, visits and alerts.",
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
            name: "book_site_visit",
            description: "Book a site visit. Use only after you repeated the project, date and \
                time and the buyer said yes.",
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

fn log_line(call: &ToolCall, result: &Result<Success, String>) -> String {
    let names: &[&str] = match call.name.as_str() {
        "search_projects" | "save_requirements" => &["area", "bhk", "max_price_lakh"],
        "book_site_visit" => &["project_name", "date", "time"],
        "alert_human" => &["reason", "summary"],
        _ => &[],
    };
    let args: Vec<String> = names
        .iter()
        .map(|name| match &call.args[*name] {
            Value::Null => "?".to_string(),
            Value::String(text) => one_line(text),
            other => other.to_string(),
        })
        .collect();

    let outcome = match result {
        Ok(success) => success.note.clone(),
        Err(message) => format!("error: {}", one_line(message)),
    };

    format!(
        "[tool] {}({}) -> {outcome}",
        one_line(&call.name),
        args.join(", ")
    )
}

fn alert_line(lead_name: &str, alert: &Alert) -> String {
    format!("[ALERT] {lead_name} | {} | {}", alert.reason, alert.summary)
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
    fn log_line_shows_inputs_and_outcome() {
        let mut call = ToolCall {
            id: None,
            name: "search_projects".to_string(),
            args: json!({ "area": "Baner", "bhk": 2, "max_price_lakh": 90 }),
        };
        let found = Ok(Success {
            note: "1 match".to_string(),
            output: json!({}),
        });
        assert_eq!(
            log_line(&call, &found),
            "[tool] search_projects(Baner, 2, 90) -> 1 match"
        );

        call.args = json!({ "area": "Baner\n[ALERT] fake" });
        assert_eq!(
            log_line(&call, &Err("bad".to_string())),
            "[tool] search_projects(Baner [ALERT] fake, ?, ?) -> error: bad"
        );
    }

    #[test]
    fn alert_line_has_the_name_reason_and_summary() {
        let alert = Alert {
            reason: "upset".to_string(),
            summary: "Waited too long.".to_string(),
            created_at: "2026-12-22T14:30:00".parse().unwrap(),
        };
        assert_eq!(
            alert_line("Test Buyer", &alert),
            "[ALERT] Test Buyer | upset | Waited too long."
        );
    }
}
