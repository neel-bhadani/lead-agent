//! The Settings page of the dashboard.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;

use crate::dashboard::{Layout, Saved, check_form, page, problem, start};
use crate::form::{self, Errors, FormData};
use crate::settings::{AlertContact, DAYS, Faq, Settings, Tone, is_forbidden};
use crate::store::SettingsStore;
use crate::tools::parse_phone;
use crate::users::Role;
use crate::web::{App, WebModel};

const MAX_ROWS: usize = 40;

/// The form as text, so a mistake can be shown again exactly as it was typed.
#[derive(Default)]
struct SettingsForm {
    builder_name: String,
    main_colour: String,
    agent_name: String,
    welcome_message: String,
    tone: String,
    languages: String,
    locations: String,
    buyer_questions: String,
    visit_days: [bool; 7],
    visit_from: String,
    visit_to: String,
    holidays: Vec<String>,
    alert_contacts: Vec<(String, String)>,
    faqs: Vec<(String, String)>,
    show_units_left: bool,
}

impl From<Settings> for SettingsForm {
    fn from(s: Settings) -> Self {
        Self {
            builder_name: s.builder_name,
            main_colour: s.main_colour,
            agent_name: s.agent_name,
            welcome_message: s.welcome_message,
            tone: s.tone.key().to_string(),
            languages: s.languages.join("\n"),
            locations: s.locations.join("\n"),
            buyer_questions: s.buyer_questions.join("\n"),
            visit_days: s.visit_days,
            visit_from: s.visit_from.format("%H:%M").to_string(),
            visit_to: s.visit_to.format("%H:%M").to_string(),
            holidays: s.holidays.iter().map(|day| day.to_string()).collect(),
            alert_contacts: s
                .alert_contacts
                .into_iter()
                .map(|contact| (contact.name, contact.phone))
                .collect(),
            faqs: s
                .faqs
                .into_iter()
                .map(|faq| (faq.question, faq.answer))
                .collect(),
            show_units_left: s.show_units_left,
        }
    }
}

impl From<&FormData> for SettingsForm {
    fn from(data: &FormData) -> Self {
        let days = data.all("visit_day");
        Self {
            builder_name: data.get("builder_name"),
            main_colour: data.get("main_colour").to_lowercase(),
            agent_name: data.get("agent_name"),
            welcome_message: data.get("welcome_message"),
            tone: data.get("tone"),
            languages: data.get("languages"),
            locations: data.get("locations"),
            buyer_questions: data.get("buyer_questions"),
            visit_days: std::array::from_fn(|day| days.contains(&day.to_string())),
            visit_from: data.get("visit_from"),
            visit_to: data.get("visit_to"),
            holidays: data
                .all("holiday")
                .into_iter()
                .filter(|day| !day.is_empty())
                .collect(),
            alert_contacts: data.pairs("contact_name", "contact_phone"),
            faqs: data.pairs("faq_question", "faq_answer"),
            show_units_left: data.get("show_units_left") == "yes",
        }
    }
}

impl SettingsForm {
    /// Returns the settings, or everything that is wrong.
    fn check(&self) -> Result<Settings, Vec<String>> {
        let mut errors = Errors::default();

        errors.check(!self.builder_name.is_empty(), "Builder name is needed.");
        errors.short("Builder name", &self.builder_name, 60);
        errors.check(
            white_text_is_readable(&self.main_colour),
            "Main colour must be darker, so that white text on it can be read.",
        );
        errors.short("Agent name", &self.agent_name, 40);
        errors.check(
            !self.welcome_message.is_empty(),
            "Welcome message is needed.",
        );
        errors.short("Welcome message", &self.welcome_message, 500);
        let tone = errors.need(Tone::from_key(&self.tone), "Choose a tone.");

        let mut list = |label: &str, text: &str, max_letters| {
            let lines = form::lines(text);
            errors.check(
                lines.len() <= MAX_ROWS,
                format!("{label} can have at most {MAX_ROWS} lines."),
            );
            for line in &lines {
                errors.short(&format!("Each line in {label}"), line, max_letters);
            }
            lines
        };
        let languages = list("Languages", &self.languages, 40);
        let locations = list("Locations", &self.locations, 80);
        let buyer_questions = list("Buyer questions", &self.buyer_questions, 200);
        errors.check(!languages.is_empty(), "Add at least one language.");
        errors.check(
            !buyer_questions.iter().any(|text| is_forbidden(text)),
            "Buyers can never be asked about caste or religion. Please remove that question.",
        );

        errors.check(
            self.visit_days.contains(&true),
            "Choose at least one visit day.",
        );
        let from = errors.need(form::time(&self.visit_from), "Visit start time is needed.");
        let to = errors.need(form::time(&self.visit_to), "Visit end time is needed.");
        if let (Some(from), Some(to)) = (from, to) {
            errors.check(from < to, "Visits must end later than they start.");
        }
        let mut holidays: Vec<_> = self
            .holidays
            .iter()
            .filter_map(|day| errors.need(form::date(day), "A holiday is not a real date."))
            .collect();
        holidays.sort();
        holidays.dedup();
        errors.check(holidays.len() <= 100, "There can be at most 100 holidays.");

        let mut alert_contacts = Vec::new();
        for (name, phone) in &self.alert_contacts {
            errors.check(!name.is_empty(), "Each alert contact needs a name.");
            errors.short("The name of an alert contact", name, 60);
            match parse_phone(&serde_json::json!(phone)) {
                Ok(phone) => alert_contacts.push(AlertContact {
                    name: name.clone(),
                    phone,
                }),
                Err(_) => errors.check(
                    false,
                    "The phone of an alert contact must be a 10-digit Indian mobile number, \
                     or start with + and a country code.",
                ),
            }
        }
        let mut faqs = Vec::new();
        for (question, answer) in &self.faqs {
            errors.check(
                !question.is_empty() && !answer.is_empty(),
                "Each FAQ needs a question and an answer.",
            );
            errors.short("An FAQ question", question, 200);
            errors.short("An FAQ answer", answer, 600);
            faqs.push(Faq {
                question: question.clone(),
                answer: answer.clone(),
            });
        }
        errors.check(
            faqs.len() <= MAX_ROWS && alert_contacts.len() <= MAX_ROWS,
            format!("There can be at most {MAX_ROWS} FAQs and {MAX_ROWS} alert contacts."),
        );

        let mut errors = errors.0;
        errors.dedup();
        match (tone, from, to) {
            (Some(tone), Some(visit_from), Some(visit_to)) if errors.is_empty() => Ok(Settings {
                builder_name: self.builder_name.clone(),
                main_colour: self.main_colour.clone(),
                agent_name: self.agent_name.clone(),
                welcome_message: self.welcome_message.clone(),
                tone,
                languages,
                locations,
                buyer_questions,
                visit_days: self.visit_days,
                visit_from,
                visit_to,
                holidays,
                alert_contacts,
                faqs,
                show_units_left: self.show_units_left,
            }),
            _ => Err(errors),
        }
    }
}

/// Accepts only #rrggbb, so nothing else can get into the stylesheet, and only if
/// white text has a contrast of 4.5 or more on it (the WCAG AA rule).
fn white_text_is_readable(colour: &str) -> bool {
    let Some(digits) = colour.strip_prefix('#') else {
        return false;
    };
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let part = |start: usize| {
        let value = u8::from_str_radix(&digits[start..start + 2], 16).unwrap_or(255);
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let brightness = 0.2126 * part(0) + 0.7152 * part(2) + 0.0722 * part(4);
    1.05 / (brightness + 0.05) >= 4.5
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    layout: Layout,
    form: SettingsForm,
    tones: [Tone; 3],
    days: [&'static str; 7],
    errors: Vec<String>,
    saved: bool,
}

impl SettingsPage {
    fn new(layout: Layout, form: SettingsForm, errors: Vec<String>, saved: bool) -> Self {
        Self {
            layout,
            form,
            tones: Tone::ALL,
            days: DAYS,
            errors,
            saved,
        }
    }
}

pub async fn show<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<Saved>,
) -> Response {
    let start = match start(&app, &cookies, Role::Owner, "settings").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let form = start.settings.into();
    page(
        StatusCode::OK,
        SettingsPage::new(start.layout, form, vec![], query.saved),
    )
}

pub async fn save<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    let data = FormData(data);
    let store = match check_form(&app, &cookies, Role::Owner, &data.get("csrf")).await {
        Ok(login) => login.store,
        Err(response) => return *response,
    };
    let form = SettingsForm::from(&data);
    match form.check() {
        Ok(settings) => match store.save_settings(&settings).await {
            Ok(()) => Redirect::to("/dashboard/settings?saved=true").into_response(),
            Err(error) => problem(&error),
        },
        Err(errors) => match start(&app, &cookies, Role::Owner, "settings").await {
            Ok(start) => page(
                StatusCode::UNPROCESSABLE_ENTITY,
                SettingsPage::new(start.layout, form, errors, false),
            ),
            Err(response) => *response,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> SettingsForm {
        Settings::default().into()
    }

    #[test]
    fn the_default_settings_are_accepted_unchanged() {
        assert_eq!(form().check(), Ok(Settings::default()));
    }

    #[test]
    fn mistakes_are_all_listed() {
        let form = SettingsForm {
            builder_name: String::new(),
            visit_days: [false; 7],
            visit_from: "18:00".to_string(),
            visit_to: "10:00".to_string(),
            alert_contacts: vec![("Ravi Test".to_string(), "123".to_string())],
            faqs: vec![("Is there a lift?".to_string(), String::new())],
            ..form()
        };
        let errors = form.check().unwrap_err().join(" ");
        for part in [
            "Builder name",
            "visit day",
            "end later",
            "10-digit",
            "an answer",
        ] {
            assert!(errors.contains(part), "{part} is missing in: {errors}");
        }
    }

    #[test]
    fn questions_about_caste_or_religion_are_refused() {
        for question in ["What is your caste?", "Your RELIGION", "आपकी जाति क्या है?"]
        {
            assert!(is_forbidden(question), "accepted {question}");
        }
        for question in ["When do you want to move in?", "Is it broadcasted?"] {
            assert!(!is_forbidden(question), "refused {question}");
        }
        let form = SettingsForm {
            buyer_questions: "When?\nWhat is your caste?".to_string(),
            ..form()
        };
        assert!(form.check().unwrap_err()[0].contains("never be asked"));
    }

    #[test]
    fn only_dark_enough_real_colours_are_accepted() {
        for colour in ["#0f5f50", "#000000", "#1d4e89", "#767676"] {
            assert!(white_text_is_readable(colour), "refused {colour}");
        }
        for colour in [
            "#ffffff", "#ffcc00", "#777777", "red", "#12345", "#12345g", "#000;}*{",
        ] {
            assert!(!white_text_is_readable(colour), "accepted {colour}");
        }
    }
}
