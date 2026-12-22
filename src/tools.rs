//! The tools the AI may ask for. The rules live here, in code, so a mistake by
//! the AI can't book a wrong visit or touch another lead.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde_json::{Value, json};

use crate::llm::{Tool, ToolCall, ToolResult};
use crate::projects::{Project, search_projects};
use crate::store::{Alert, Lead, LeadStore, Visit};

const MAX_BHK: u64 = 10;
/// 100 crore. A bigger number usually means the AI sent rupees instead of lakh.
const MAX_BUDGET_LAKH: u64 = 10_000;
const FIRST_VISIT: NaiveTime = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
const LAST_VISIT: NaiveTime = NaiveTime::from_hms_opt(18, 0, 0).unwrap();

const VISIT_BOOKED: &str = "visit_booked";
/// A fixed list, so "once per reason" still works when the AI words things differently.
const ALERT_REASONS: [&str; 8] = [
    VISIT_BOOKED,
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
    lead_id: u32,
    projects: Vec<Project>,
}

impl<S: LeadStore> Toolbox<S> {
    pub fn new(store: S, lead_id: u32, projects: Vec<Project>) -> Self {
        Self {
            store,
            lead_id,
            projects,
        }
    }

    /// Runs the tool the AI asked for. A mistake by the AI becomes an error it
    /// can read and fix, not a crash.
    pub fn run(&mut self, call: ToolCall, now: NaiveDateTime) -> ToolResult {
        let result = match call.name.as_str() {
            "get_lead" => self.get_lead(),
            "search_projects" => self.search(&call.args),
            "save_requirements" => self.save_requirements(&call.args),
            "book_site_visit" => self.book_site_visit(&call.args, now.date()),
            "alert_human" => self.alert_human(&call.args),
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

    fn lead(&self) -> Result<Lead, String> {
        self.store
            .find(self.lead_id)
            .ok_or("The lead could not be loaded.".to_string())
    }

    fn get_lead(&self) -> Result<Success, String> {
        let lead = self.lead()?;
        let visits: Vec<Value> = lead.visits.iter().map(visit_json).collect();

        Ok(Success {
            note: lead.name.clone(),
            output: json!({
                "name": lead.name,
                "requirements": lead.requirements,
                "booked_visits": visits
            }),
        })
    }

    fn search(&self, args: &Value) -> Result<Success, String> {
        let area = parse_area(&args["area"])?;
        let bhk = parse_bhk(&args["bhk"])?;
        let max_price_lakh = parse_budget(&args["max_price_lakh"])?;

        let matches = search_projects(&self.projects, &area, bhk, max_price_lakh);
        let note = match matches.len() {
            1 => "1 match".to_string(),
            count => format!("{count} matches"),
        };

        Ok(Success {
            note,
            output: json!({ "matches": matches }),
        })
    }

    fn save_requirements(&mut self, args: &Value) -> Result<Success, String> {
        // Check everything first, so one wrong field means nothing is saved.
        let area = optional(&args["area"], parse_area)?;
        let bhk = optional(&args["bhk"], parse_bhk)?;
        let max_price_lakh = optional(&args["max_price_lakh"], parse_budget)?;

        if area.is_none() && bhk.is_none() && max_price_lakh.is_none() {
            return Err("Give at least one of area, bhk or max_price_lakh.".to_string());
        }

        let mut lead = self.lead()?;
        let saved = &mut lead.requirements;
        // A new value replaces the old one. A missing value keeps the old one.
        saved.area = area.or(saved.area.take());
        saved.bhk = bhk.or(saved.bhk);
        saved.max_price_lakh = max_price_lakh.or(saved.max_price_lakh);

        let output = json!({ "saved_requirements": lead.requirements });
        self.store.save(lead);

        Ok(Success {
            note: "saved".to_string(),
            output,
        })
    }

    fn book_site_visit(&mut self, args: &Value, today: NaiveDate) -> Result<Success, String> {
        let wanted = args["project_name"].as_str().unwrap_or_default().trim();
        let project_name = self
            .projects
            .iter()
            .find(|p| p.name.to_lowercase() == wanted.to_lowercase())
            .map(|p| p.name.clone())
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

        let mut lead = self.lead()?;
        // Visits that already happened don't count, so the buyer can go again.
        let existing = lead
            .visits
            .iter()
            .find(|v| v.project_name == project_name && v.date >= today);
        if let Some(visit) = existing {
            return Err(format!(
                "Not booked again: this buyer already has a visit to {project_name} on {} at {}. \
                 To change it, use alert_human with reason change_visit.",
                long_date(visit.date),
                visit.time.format("%H:%M")
            ));
        }

        let visit = Visit {
            project_name,
            date,
            time,
        };
        let output = json!({
            "booked": visit_json(&visit),
            "next_step": "Call alert_human with reason visit_booked."
        });
        lead.visits.push(visit);
        self.store.save(lead);

        Ok(Success {
            note: "booked".to_string(),
            output,
        })
    }

    fn alert_human(&mut self, args: &Value) -> Result<Success, String> {
        let reason = args["reason"].as_str().unwrap_or_default();
        if !ALERT_REASONS.contains(&reason) {
            return Err(format!(
                "reason must be one of: {}.",
                ALERT_REASONS.join(", ")
            ));
        }
        let summary = one_line(args["summary"].as_str().unwrap_or_default());
        if summary.is_empty() {
            return Err("summary must say what the salesperson needs to know.".to_string());
        }

        let mut lead = self.lead()?;
        let already_sent = lead.alerts.iter().filter(|a| a.reason == reason).count();
        // Once per reason, except bookings: the salesperson must hear about each one.
        let allowed = if reason == VISIT_BOOKED {
            lead.visits.len()
        } else {
            1
        };
        if allowed == 0 {
            return Err("No visit is booked yet, so there is nothing to alert.".to_string());
        }
        if already_sent >= allowed {
            return Ok(Success {
                note: "already alerted".to_string(),
                output: json!({ "status": "The salesperson was already told about this." }),
            });
        }

        let alert = Alert {
            reason: reason.to_string(),
            summary,
        };
        println!("{}", alert_line(&lead.name, &alert));
        lead.alerts.push(alert);
        self.store.save(lead);

        Ok(Success {
            note: "alerted".to_string(),
            output: json!({ "status": "The salesperson has been told." }),
        })
    }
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
            description: "Get the current buyer's name, saved requirements and booked visits.",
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
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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
        };
        assert_eq!(
            alert_line("Test Buyer", &alert),
            "[ALERT] Test Buyer | upset | Waited too long."
        );
    }
}
