//! What one builder can change on the Settings page.
//!
//! The rules builders can never change are not here. They are in agent.rs (the
//! instructions) and tools.rs (the checks).

use chrono::{Datelike, NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::projects::CustomField;

pub const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// Buyers can never be asked about these, and answers with them are not saved.
const FORBIDDEN_WORDS: [&str; 12] = [
    "caste",
    "castes",
    "religion",
    "religions",
    "religious",
    "jati",
    "jaati",
    "gotra",
    "dharma",
    "जाति",
    "जात",
    "धर्म",
];

/// True if the text mentions caste or religion.
pub fn is_forbidden(text: &str) -> bool {
    text.to_lowercase()
        .split(|c: char| c.is_whitespace() || c.is_ascii_punctuation() || c == '।')
        .any(|word| FORBIDDEN_WORDS.contains(&word))
}

/// Saved as JSON. `default` fills in anything an older save doesn't have.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub builder_name: String,
    /// Like #0f5f50. The form only accepts colours that white text can be read on.
    pub main_colour: String,
    /// May be empty.
    pub agent_name: String,
    pub welcome_message: String,
    pub tone: Tone,
    pub languages: Vec<String>,
    pub locations: Vec<String>,
    pub buyer_questions: Vec<String>,
    /// Monday first.
    pub visit_days: [bool; 7],
    pub visit_from: NaiveTime,
    pub visit_to: NaiveTime,
    pub holidays: Vec<NaiveDate>,
    pub alert_contacts: Vec<AlertContact>,
    pub faqs: Vec<Faq>,
    /// If buyers may know how many units are left.
    pub show_units_left: bool,
}

/// A fixed list, so the tone can't be used to give the AI other instructions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Tone {
    Friendly,
    Formal,
    Brief,
}

impl Tone {
    pub const ALL: [Self; 3] = [Self::Friendly, Self::Formal, Self::Brief];

    pub fn key(&self) -> &'static str {
        match self {
            Self::Friendly => "friendly",
            Self::Formal => "formal",
            Self::Brief => "brief",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Friendly => "Warm and friendly",
            Self::Formal => "Formal and respectful",
            Self::Brief => "Short and direct",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tone| tone.key() == key)
    }
}

/// Somebody in the sales team. Never sent to the AI or shown to buyers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertContact {
    pub name: String,
    pub phone: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Faq {
    pub question: String,
    pub answer: String,
}

impl Default for Settings {
    fn default() -> Self {
        let time = |hour| NaiveTime::from_hms_opt(hour, 0, 0).expect("a valid time");
        Self {
            builder_name: "Demo Homes".to_string(),
            main_colour: "#0f5f50".to_string(),
            agent_name: String::new(),
            welcome_message: "Welcome! I can help you find a property or plan a site visit. \
                What are you looking for?"
                .to_string(),
            tone: Tone::Friendly,
            languages: vec!["English".to_string(), "Hindi".to_string()],
            locations: vec![],
            buyer_questions: vec![],
            visit_days: [true; 7],
            visit_from: time(10),
            visit_to: time(18),
            holidays: vec![],
            alert_contacts: vec![],
            faqs: vec![],
            show_units_left: false,
        }
    }
}

impl Settings {
    /// The second fake builder.
    pub fn demo_villas() -> Self {
        let texts = |texts: &[&str]| texts.iter().map(|text| text.to_string()).collect();
        Self {
            builder_name: "Demo Villas".to_string(),
            main_colour: "#8a3b12".to_string(),
            welcome_message: "Welcome to Demo Villas! Are you looking for a villa or a plot?"
                .to_string(),
            languages: texts(&["English", "Marathi"]),
            locations: texts(&["Bavdhan", "Mulshi"]),
            buyer_questions: texts(&[
                "Do you want to build soon or later?",
                "Is it for living or for weekends?",
            ]),
            // Closed on Mondays.
            visit_days: [false, true, true, true, true, true, true],
            ..Self::default()
        }
    }

    /// Checks a visit against the days, hours and holidays. The error is for the AI.
    pub fn check_visit(&self, date: NaiveDate, time: NaiveTime) -> Result<(), String> {
        let day = date.weekday().num_days_from_monday() as usize;
        if !self.visit_days[day] {
            return Err(format!(
                "There are no visits on {}. Visit days are: {}.",
                DAYS[day],
                self.day_names().join(", ")
            ));
        }
        if self.holidays.contains(&date) {
            return Err(format!("{date} is a holiday, so there are no visits."));
        }
        if !(self.visit_from..=self.visit_to).contains(&time) {
            return Err(format!(
                "time must be between {} and {}.",
                self.visit_from.format("%H:%M"),
                self.visit_to.format("%H:%M")
            ));
        }
        Ok(())
    }

    pub fn day_names(&self) -> Vec<&'static str> {
        DAYS.into_iter()
            .zip(self.visit_days)
            .filter_map(|(name, open)| open.then_some(name))
            .collect()
    }

    /// What the AI is told about the builder. It is JSON, so a text can't end the
    /// block early and pretend to be one of our instructions. The alert contacts are
    /// left out, because the AI could pass them on to a buyer.
    pub fn for_ai(&self, fields: &[CustomField], today: NaiveDate) -> Value {
        let features: Vec<Value> = fields
            .iter()
            .filter(|field| field.active && field.searchable)
            .map(|field| json!({ "name": field.name, "type": field.kind.key() }))
            .collect();
        let holidays: Vec<_> = self.holidays.iter().filter(|day| **day >= today).collect();
        json!({
            "builder_name": self.builder_name,
            "assistant_name": self.agent_name,
            "tone": self.tone.label(),
            "languages": self.languages,
            "locations": self.locations,
            "buyer_questions": self.buyer_questions,
            "visit_days": self.day_names(),
            "visit_hours": format!(
                "{} to {}",
                self.visit_from.format("%H:%M"),
                self.visit_to.format("%H:%M")
            ),
            "holidays": holidays,
            "faqs": self.faqs,
            "searchable_features": features,
        })
    }

    /// The letter in the small square logo.
    pub fn initial(&self) -> char {
        self.builder_name.chars().next().unwrap_or('H')
    }

    /// A tiny stylesheet with the colour. style.css uses it as var(--main).
    pub fn css(&self) -> String {
        format!(":root {{ --main: {}; }}\n", self.main_colour)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visits_follow_the_days_hours_and_holidays() {
        let settings = Settings {
            visit_days: [true, true, false, true, true, true, false],
            visit_from: "09:30:00".parse().unwrap(),
            holidays: vec!["2026-12-25".parse().unwrap()],
            ..Settings::default()
        };
        let check = |date: &str, time: &str| {
            settings.check_visit(date.parse().unwrap(), time.parse().unwrap())
        };

        assert_eq!(check("2026-12-24", "09:30:00"), Ok(())); // a Thursday
        assert_eq!(check("2026-12-24", "18:00:00"), Ok(()));
        let wednesday = check("2026-12-23", "11:00:00").unwrap_err();
        assert!(wednesday.contains("no visits on Wednesday"));
        assert!(
            check("2026-12-25", "11:00:00")
                .unwrap_err()
                .contains("holiday")
        );
        assert!(
            check("2026-12-24", "09:29:00")
                .unwrap_err()
                .contains("09:30")
        );
    }

    #[test]
    fn settings_saved_by_an_older_version_still_open() {
        let settings: Settings = serde_json::from_str(r#"{"builder_name":"Test"}"#).unwrap();
        assert_eq!(settings.builder_name, "Test");
        assert_eq!(settings.visit_from, Settings::default().visit_from);
    }

    #[test]
    fn the_ai_never_gets_the_alert_contacts() {
        let settings = Settings {
            alert_contacts: vec![AlertContact {
                name: "Ravi Test".to_string(),
                phone: "+919800000099".to_string(),
            }],
            ..Settings::default()
        };
        let text = settings
            .for_ai(&[], "2026-12-22".parse().unwrap())
            .to_string();
        assert!(!text.contains("Ravi") && !text.contains("98000"));
    }
}
