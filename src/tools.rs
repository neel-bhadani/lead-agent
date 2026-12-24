//! The tools the AI may ask for. The rules live here, in code, so a mistake by
//! the AI can't book a wrong visit or touch another lead.

use chrono::{NaiveDate, NaiveDateTime};
use serde_json::{Value, json};

use crate::cards::Card;
use crate::choice;
use crate::llm::{Tool, ToolCall, ToolResult};
use crate::money::parse_budget;
use crate::projects::{
    Availability, CustomField, FeatureWish, FieldKind, Kind, ListFilter, Project, Search, Unit,
    Wish, by_name, for_buyers, same, similar,
};
use crate::settings::{Settings, is_forbidden};
use crate::store::{
    Answer, Booking, ChatMessage, Contact, Lead, LeadStore, NewAlert, NewMessage, PropertyList,
    Requirements, Sender, SettingsStore, StoreError, Visit, VisitState,
};
use crate::when::{Said, date_from, time_from};

const MAX_BHK: u64 = 10;
/// Projects shown at once by list_projects.
const LIST_SIZE: usize = 5;
/// After this many buyer messages without a match, offer a call.
const SEARCHES_BEFORE_CALL: u32 = 2;
/// Where we look for what the buyer chose, and for the date and time of a visit.
const RECENT_MESSAGES: u32 = 20;
const MAX_NAME_CHARS: usize = 100;
const MAX_ANSWER_CHARS: usize = 300;
/// A shorter part of a name could mean almost any project.
const MIN_NAME_PART: usize = 4;
/// Also used for Hidden projects, so the AI can't tell that they exist.
const NO_SUCH_PROJECT: &str =
    "There is no project with that name. Use an exact name from search_projects.";
/// After showing what we have for the type that the buyer named.
const ASK_ONE: &str = "First say what we have. Then ask at most one short question, for \
    example which one they like or which area they want.";
/// Words that make a message a question or show doubt, in English, Hindi and Hindi
/// in English letters. Then we never book, even if the AI wants to. A wrong guess here
/// only means that the buyer is asked again.
const UNCLEAR_WORDS: [&str; 40] = [
    "what",
    "how",
    "which",
    "why",
    "who",
    "when",
    "where",
    "maybe",
    "perhaps",
    "think",
    "later",
    "wait",
    "unsure",
    "cancel",
    "don't",
    "dont",
    "kya",
    "kyu",
    "kyun",
    "kitna",
    "kitne",
    "kab",
    "kahan",
    "kaise",
    "kaun",
    "shayad",
    "sochna",
    "sochke",
    "baad",
    "ruko",
    "nahi",
    "क्या",
    "क्यों",
    "कितना",
    "कब",
    "कहाँ",
    "कैसे",
    "शायद",
    "बाद",
    "नहीं",
];
/// These only count at the start, as in "Is there parking" or "No, thanks".
const UNCLEAR_FIRST_WORDS: [&str; 8] = ["is", "are", "does", "do", "has", "any", "no", "not"];
const UNCLEAR_PHRASES: [&str; 4] = ["not sure", "let me", "hold on", "not now"];

/// Sent by our code with every booking, never by the AI.
pub const VISIT_BOOKED: &str = "visit_booked";
/// Instead of visit_booked, while the builder's own system has not accepted the visit.
pub const VISIT_REQUESTED: &str = "visit_requested";
pub const VISIT_REFUSED: &str = "visit_refused";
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

impl<S: LeadStore + SettingsStore> Toolbox<S> {
    /// Runs the tool the AI asked for. A mistake by the AI becomes an error it
    /// can read and fix, not a crash. Also returns cards to show the buyer.
    /// `buyer_text` is the message being answered.
    pub async fn run(
        &self,
        call: ToolCall,
        now: NaiveDateTime,
        buyer_text: &str,
    ) -> (ToolResult, Vec<Card>) {
        let result = match call.name.as_str() {
            "get_lead" => self.get_lead(now).await,
            "search_projects" => self.search(&call.args).await,
            "list_projects" => self.list_projects(&call.args).await,
            "get_project" => self.get_project(&call.args).await,
            "save_requirements" => self.save_requirements(&call.args, buyer_text).await,
            "save_contact" => self.save_contact(&call.args).await,
            "save_answer" => self.save_answer(&call.args).await,
            "propose_site_visit" => self.propose_site_visit(&call.args, now, buyer_text).await,
            "book_site_visit" => self.book_site_visit(now, buyer_text).await,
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

    /// Every project that buyers may know about, also what is sold out.
    async fn projects(&self) -> Result<Vec<Project>, String> {
        let settings = self.store.settings().await.map_err(database_error)?;
        let all = self.store.all_projects().await.map_err(database_error)?;
        Ok(for_buyers(all, settings.show_units_left))
    }

    async fn get_lead(&self, now: NaiveDateTime) -> Result<Success, String> {
        let lead = self.lead().await.map_err(database_error)?;
        Ok(Success::new("found", lead_json(&lead, now)))
    }

    async fn search(&self, args: &Value) -> Result<Success, String> {
        let kind = optional(&args["type"], parse_kind)?;
        let area = optional(&args["area"], parse_area)?;
        let bhk = optional(&args["bhk"], parse_bhk)?;
        let max_price = optional(&args["budget"], budget)?;
        // Shops, offices and plots have no BHK, so a saved one doesn't count for them.
        let bhk = bhk.filter(|_| kind.is_none_or(|kind| kind.has_bhk()));
        if kind.is_none() && bhk.is_none() {
            return Err("Ask the buyer which type of property they want.".to_string());
        }
        let (Some(area), Some(max_price)) = (area.clone(), max_price) else {
            // Something to look at first, and only then a question.
            let known = Requirements {
                kind,
                area,
                bhk,
                budget: None,
            };
            return self.show_first(&known).await;
        };
        let fields = self.store.custom_fields().await.map_err(database_error)?;
        let search = Search {
            kind,
            area,
            bhk,
            max_price,
            features: parse_wishes(&args["features"], &fields)?,
        };

        let all = self.projects().await?;
        let matches = search.matches(&all);
        let failed = self
            .store
            .save_search_result(self.lead_id, !matches.is_empty())
            .await
            .map_err(database_error)?;
        let wanted: Vec<u32> = search.features.iter().map(|wish| wish.field_id).collect();
        if matches.is_empty() {
            return Ok(closest(&search, &all, &fields, &wanted, failed));
        }
        let note = match matches.len() {
            1 => "1 project".to_string(),
            count => format!("{count} projects"),
        };

        Ok(Success {
            note,
            cards: matches
                .iter()
                .map(|project| Card::project(project, &wanted))
                .collect(),
            output: json!({ "matches": matches.iter().map(project_json).collect::<Vec<_>>() }),
        })
    }

    /// What fits the details that the buyer has given so far. They see it before they are
    /// asked for the rest.
    async fn show_first(&self, wants: &Requirements) -> Result<Success, String> {
        let kind = wants.kind;
        let filter = json!({
            "type": kind.map(|kind| kind.name()),
            "area": wants.area,
            "bhk": wants.bhk.filter(|_| kind.is_none_or(|kind| kind.has_bhk())),
        });
        let mut shown = self.list_projects(&filter).await?;
        let found = !shown.cards.is_empty();
        if found {
            let next = shown.output["next_step"].as_str().unwrap_or_default();
            shown.output["next_step"] = json!(format!("{next} {ASK_ONE}"));
        }
        Ok(shown)
    }

    /// Every project with something for sale, some at a time. The buyer may limit it.
    async fn list_projects(&self, args: &Value) -> Result<Success, String> {
        let more = args["more"].as_bool().unwrap_or(false);
        let mut filter = ListFilter {
            kind: optional(&args["type"], parse_kind)?,
            area: optional(&args["area"], parse_area)?,
            bhk: optional(&args["bhk"], parse_bhk)?,
        };
        let last = self
            .store
            .last_list(self.lead_id)
            .await
            .map_err(database_error)?;
        let last_filter: ListFilter = serde_json::from_str(&last.filter).unwrap_or_default();
        if more && filter == ListFilter::default() {
            filter = last_filter.clone();
        }

        let known = self.projects().await?;
        let all = ListFilter::default().matches(&known);
        let types: Vec<&str> = Kind::ALL
            .iter()
            .filter(|kind| all.iter().flat_map(|p| &p.units).any(|u| u.kind == **kind))
            .map(|kind| kind.name())
            .collect();
        let mut areas: Vec<&str> = all.iter().map(|project| project.area.as_str()).collect();
        areas.sort_by_key(|area| area.to_lowercase());
        areas.dedup_by(|a, b| same(a, b));
        let found = filter.matches(&known);

        // Continue only the same list, and only after a page that the buyer really saw.
        let start = match last.start as usize {
            _ if !more || filter != last_filter => 0,
            start if last.seen => start + LIST_SIZE,
            start => start,
        };
        let start = if start < found.len() { start } else { 0 };
        let saved = serde_json::to_string(&filter).unwrap_or_default();
        self.store
            .save_list(self.lead_id, start as u32, &saved)
            .await
            .map_err(database_error)?;

        let shown = &found[start..found.len().min(start + LIST_SIZE)];
        let left = found.len() - start - shown.len();
        let next_step = if all.is_empty() {
            "Nothing is available right now. Say so and offer a call from the sales team."
        } else if found.is_empty() {
            "Nothing available fits this. Say so, and tell the buyer which types and areas we have."
        } else if more && start == 0 && last.seen {
            "The buyer has seen the whole list, so this is its start again. Say so."
        } else if left > 0 {
            "The buyer sees these as cards. Say how many projects there are in total and offer \
             to show more."
        } else {
            "The buyer sees these as cards. There are no more after these."
        };
        Ok(Success {
            note: format!("{} of {}", shown.len(), found.len()),
            cards: shown.iter().map(|p| Card::project(p, &[])).collect(),
            output: json!({
                "projects": shown.iter().map(project_json).collect::<Vec<_>>(),
                "total_projects": found.len(),
                "not_shown_yet": left,
                "areas": areas,
                "types": types,
                "next_step": next_step
            }),
        })
    }

    /// All saved details of one project with its unit types, to answer the buyer's
    /// questions. If what they asked for is sold out, also what to offer instead.
    async fn get_project(&self, args: &Value) -> Result<Success, String> {
        let all = self.projects().await?;
        let project = find_project(args, &all)
            .or_else(|| find_by_part(args, &all))
            .ok_or(NO_SUCH_PROJECT)?;
        let lead = self.lead().await.map_err(database_error)?;
        self.note_interest(project, &lead).await?;

        let mut output = project_json(project);
        output["availability"] = json!(match project.is_available() {
            true => Availability::Available.name(),
            false => Availability::SoldOut.name(),
        });
        let asked = args["unit_type"].as_str().unwrap_or_default();
        let units = project.find_units(asked);
        let sold_out = !units.is_empty() && units.iter().all(|unit| !unit.is_available());
        if project.is_available() && !sold_out {
            if units.is_empty() && !asked.trim().is_empty() {
                output["note"] =
                    json!("This project has no such unit type. Say so and tell what it has.");
            }
            // A card each time would repeat itself.
            let show = args["show"].as_bool().unwrap_or(false);
            let shown = project.only_available().filter(|_| show);
            return Ok(Success {
                note: "found".to_string(),
                cards: shown.iter().map(|p| Card::project(p, &[])).collect(),
                output,
            });
        }

        // The buyer didn't say which one, so use what they want or simply the first.
        let wants = &lead.requirements;
        let wanted = |unit: &&Unit| wants.kind.is_none_or(|kind| unit.kind == kind);
        let sold = units.first().copied();
        let sold = sold.or_else(|| project.units.iter().find(wanted));
        let sold = sold.or(project.units.first()).ok_or(NO_SUCH_PROJECT)?;
        let similar = similar(project, sold, &all, wants.budget);
        let others: Vec<Value> = similar
            .others
            .iter()
            .map(|other| {
                let mut json = project_json(other);
                if !same(&other.area, &project.area) {
                    json["differences"] = json!([format!("In another area: {}", other.area)]);
                }
                json
            })
            .collect();
        let here = similar.same_project.as_ref().map(|p| units_json(&p.units));
        output["sold_out"] = json!(sold.label);
        output["other_unit_types_here"] = json!(here.unwrap_or(json!([])));
        output["similar_available"] = json!(others);
        let mut note = "Say that this is sold out. Offer other_unit_types_here first, and only \
                        then similar_available, which is in other projects."
            .to_string();
        if similar.different_bhk {
            note.push_str(
                " Nothing in other projects has the same BHK. If you offer those, say clearly \
                 that they have a different BHK, and which one.",
            );
        }
        output["note"] = json!(note);
        let cards = similar.same_project.iter().chain(&similar.others);
        Ok(Success {
            note: format!(
                "sold out, {} similar",
                similar.same_project.iter().len() + similar.others.len()
            ),
            cards: cards.map(|p| Card::project(p, &[])).collect(),
            output,
        })
    }

    /// Remembers that the buyer asked about this project. A buyer who comes from its ad and
    /// has not named an area is looking there.
    async fn note_interest(&self, project: &Project, lead: &Lead) -> Result<(), String> {
        self.store
            .add_interest(self.lead_id, project.id)
            .await
            .map_err(database_error)?;
        let from_ad = lead.origin.ad_project.as_ref();
        if lead.requirements.area.is_some() || from_ad.is_none_or(|ad| !same(ad, &project.name)) {
            return Ok(());
        }
        let wants = Requirements {
            area: Some(project.area.clone()),
            ..lead.requirements.clone()
        };
        self.store
            .save_requirements(self.lead_id, &wants)
            .await
            .map_err(database_error)
    }

    async fn save_requirements(&self, args: &Value, buyer_text: &str) -> Result<Success, String> {
        // Check everything first, so one wrong field means nothing is saved.
        let kind = optional(&args["type"], parse_kind)?;
        let area = optional(&args["area"], parse_area)?;
        let bhk = optional(&args["bhk"], parse_bhk)?;
        let budget = optional(&args["budget"], budget)?;

        if kind.is_none() && area.is_none() && bhk.is_none() && budget.is_none() {
            return Err("Give at least one of type, area, bhk or budget.".to_string());
        }

        // A new value replaces the old one. A missing value keeps the old one.
        let old = self.lead().await.map_err(database_error)?.requirements;
        let wants = Requirements {
            kind: kind.or(old.kind),
            area: area.or(old.area),
            bhk: bhk.or(old.bhk),
            budget: budget.or(old.budget),
        };
        self.store
            .save_requirements(self.lead_id, &wants)
            .await
            .map_err(database_error)?;

        // A buyer who names a type sees what we have, whatever the AI wants to ask first.
        let named = kind.is_some_and(|kind| choice::kinds_said(buyer_text).contains(&kind));
        if named && (wants.area.is_none() || wants.budget.is_none()) {
            // Only what they say now, because the rest may be about something else.
            let said = Requirements {
                kind,
                area: optional(&args["area"], parse_area)?,
                bhk,
                budget: None,
            };
            let shown = self.show_first(&said).await?;
            return Ok(Success {
                note: format!("saved, {}", shown.note),
                output: json!({ "saved_requirements": wants, "we_have": shown.output }),
                cards: shown.cards,
            });
        }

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

    /// Saves the answer to one of the builder's own questions.
    async fn save_answer(&self, args: &Value) -> Result<Success, String> {
        let settings = self.store.settings().await.map_err(database_error)?;
        let asked = args["question"].as_str().unwrap_or_default();
        let question = settings
            .buyer_questions
            .into_iter()
            .find(|question| same(question, asked))
            .ok_or("question must be copied exactly from buyer_questions.")?;
        let answer = one_line(args["answer"].as_str().unwrap_or_default());
        if answer.is_empty() || answer.chars().count() > MAX_ANSWER_CHARS {
            return Err(format!(
                "answer must have 1 to {MAX_ANSWER_CHARS} characters."
            ));
        }
        if is_forbidden(&question) || is_forbidden(&answer) {
            return Err("Not saved: never save anything about caste or religion.".to_string());
        }

        let answer = Answer { question, answer };
        self.store
            .save_answer(self.lead_id, &answer)
            .await
            .map_err(database_error)?;
        Ok(Success::new("saved", json!({ "saved_answer": answer })))
    }

    /// The recent chat, with the message that is being answered as the last one.
    async fn recent_chat(
        &self,
        now: NaiveDateTime,
        buyer_text: &str,
    ) -> Result<Vec<ChatMessage>, String> {
        let messages = self.store.recent_messages(self.lead_id, RECENT_MESSAGES);
        let mut messages = messages.await.map_err(database_error)?;
        let is_it = |m: &ChatMessage| {
            m.message.sender == Sender::Buyer && m.message.text.trim() == buyer_text.trim()
        };
        if !messages.last().is_some_and(is_it) {
            messages.push(ChatMessage {
                id: 0,
                message: NewMessage {
                    sender: Sender::Buyer,
                    text: buyer_text.to_string(),
                    sent_at: now,
                    client_id: None,
                    reply_to: None,
                    cards: vec![],
                },
            });
        }
        Ok(messages)
    }

    /// Checks the details and saves them for the buyer to confirm. Books nothing. The
    /// project, the unit type, the date and the time must all be the buyer's choice.
    async fn propose_site_visit(
        &self,
        args: &Value,
        now: NaiveDateTime,
        buyer_text: &str,
    ) -> Result<Success, String> {
        let all = self.projects().await?;
        let project = find_project(args, &all).ok_or(NO_SUCH_PROJECT)?;
        let asked = args["unit_type"].as_str().unwrap_or_default();
        let asked_for = project.find_units(asked);
        let is_sold_out = !asked_for.is_empty() && asked_for.iter().all(|u| !u.is_available());
        if is_sold_out || !project.is_available() {
            unit_to_visit(project, asked)?; // says that it is sold out
        }
        let lead = self.lead().await.map_err(database_error)?;
        let chat = self.recent_chat(now, buyer_text).await?;

        let possible = choice::projects(&chat, &all, lead.origin.ad_project.as_deref());
        if possible.len() != 1 || possible[0].id != project.id {
            return Ok(not_chosen(&possible));
        }
        let unit = unit_to_visit(project, asked)?;
        let possible = choice::units(&chat, project, &all);
        if possible.len() != 1 || possible[0].id != unit.id {
            return Err(which_unit(&possible));
        }

        let settings = self.store.settings().await.map_err(database_error)?;
        let said: Vec<Said> = chat
            .into_iter()
            .filter(|m| m.message.sender == Sender::Buyer)
            .map(|m| Said {
                text: m.message.text,
                on: m.message.sent_at.date(),
            })
            .collect();
        let words = |name: &str| args[name].as_str().unwrap_or_default();
        let hours = (settings.visit_from, settings.visit_to);
        let date = date_from(words("date_words"), &said);
        let time = time_from(words("time_words"), &said, hours);
        let (date, time) = match (date, time) {
            (Ok(date), Ok(time)) => (date, time),
            (Err(date), Err(_)) => {
                return Err(format!(
                    "{date} The time is missing or not clear either, so ask for the day and \
                     time together, in one question."
                ));
            }
            (Err(error), _) | (_, Err(error)) => return Err(error),
        };
        let visit = Visit {
            project_id: project.id,
            project_name: project.name.clone(),
            unit_id: unit.id,
            unit: unit.label.clone(),
            state: VisitState::Requested,
            status: unit.status,
            date,
            time,
            list: PropertyList::Current,
        };

        check_visit(&visit, &lead, &settings, now)?;
        // The yes is the last step, so everything else must be ready before it.
        if !has_contact(&lead) {
            return Err(
                "Not ready yet: the buyer's name and phone are needed first. Ask for what is \
                 missing, use save_contact, then call propose_site_visit again."
                    .to_string(),
            );
        }
        self.store
            .propose_visit(self.lead_id, &visit, now)
            .await
            .map_err(database_error)?;
        self.note_interest(project, &lead).await?;
        // A buyer who says only "2 BHK" and then picks a flat wants a flat. What they
        // said themselves is never changed.
        let old = self.lead().await.map_err(database_error)?.requirements;
        let same_kind = old.kind.is_none_or(|kind| kind == unit.kind);
        let wants = Requirements {
            kind: old.kind.or(Some(unit.kind)),
            bhk: old.bhk.or(unit.bhk.filter(|_| same_kind)),
            ..old.clone()
        };
        if wants != old {
            self.store
                .save_requirements(self.lead_id, &wants)
                .await
                .map_err(database_error)?;
        }

        Ok(Success::new(
            "waiting for the buyer",
            json!({
                "pending_visit": visit_json(&visit),
                "status": "Not booked yet. The buyer sees these details on a card. Ask them \
                    naturally, for example: Shall I book this visit?"
            }),
        ))
    }

    /// Handles the Confirm button without the AI, so a booking never depends on what the
    /// AI decides to do. Returns the reply for the buyer, or None if this message is not
    /// from the button or the AI has to explain a problem.
    pub async fn confirm(
        &self,
        now: NaiveDateTime,
        text: &str,
    ) -> Result<Option<String>, StoreError> {
        let lead = self.lead().await?;
        let is_confirm = |visit: &&Visit| confirm_text(visit) == text.trim();
        let pending = lead
            .recent_proposal(now)
            .map(|pending| &pending.visit)
            .filter(is_confirm);
        let Some(visit) = pending else {
            // The same button again, for example after a lost connection.
            let mut saved = lead.visits.iter().filter(|visit| visit.date >= now.date());
            return Ok(saved.find(is_confirm).and_then(|visit| {
                let booking = match visit.state {
                    VisitState::Booked => Booking::Booked,
                    VisitState::Requested => Booking::Requested,
                    VisitState::Refused => Booking::Refused,
                };
                booking_text(booking, visit)
            }));
        };

        let result = self.book_pending(now, text).await;
        let line = result.as_ref().map(booking_note);
        println!(
            "[visit] Lead {}: confirm -> {}",
            self.lead_id,
            line.unwrap_or("not possible")
        );
        Ok(result.ok().and_then(|booking| booking_text(booking, visit)))
    }

    /// The same for the AI, when the buyer said yes in their own words. It takes no
    /// inputs, so the AI can't change the details the buyer saw.
    async fn book_site_visit(
        &self,
        now: NaiveDateTime,
        buyer_text: &str,
    ) -> Result<Success, String> {
        let lead = self.lead().await.map_err(database_error)?;
        let visit = lead
            .recent_proposal(now)
            .map(|pending| visit_json(&pending.visit));
        let booking = self.book_pending(now, buyer_text).await?;
        let note = booking_note(&booking);
        match booking {
            Booking::Booked => Ok(Success::new(
                note,
                json!({
                    "booked": visit,
                    "status": "The salesperson has been told about this visit."
                }),
            )),
            Booking::Requested => Ok(Success::new(
                note,
                json!({
                    "requested": visit,
                    "status": "NOT booked yet. Tell the buyer that the visit is requested and \
                        that the team will confirm it. Never say that it is booked, or that \
                        it is not available."
                }),
            )),
            Booking::Refused => Err(
                "Not booked: the builder's system did not accept this visit. Tell the buyer \
                 that it is not booked and that the team has been told and will help."
                    .to_string(),
            ),
            // The checks normally catch this. The database rule is the safety net.
            Booking::AlreadyBooked => {
                Err("Not booked again: this visit is already saved.".to_string())
            }
            Booking::NotAvailable(status) => Err(not_available(status)),
        }
    }

    /// All rules for a booking. An error is a text for the AI, and nothing was saved.
    async fn book_pending(&self, now: NaiveDateTime, buyer_text: &str) -> Result<Booking, String> {
        let lead = self.lead().await.map_err(database_error)?;
        let pending = lead.recent_proposal(now).ok_or(
            "Not booked: no visit is waiting for a yes, or it is over 24 hours old. \
             Use propose_site_visit first.",
        )?;
        if pending.visit.status != Availability::Available {
            return Ok(Booking::NotAvailable(pending.visit.status));
        }
        if !pending.answered {
            return Err(
                "Not booked: the buyer has not answered yet. Tell them the visit details, \
                 ask if you should book it and wait for their next message."
                    .to_string(),
            );
        }
        if is_unclear(buyer_text) {
            return Err(
                "Not booked: the buyer asked a question or is not sure. Answer them first, then ask again if \
                 you should book the visit."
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
        // Check again, because a day may have passed or the settings may have changed.
        let settings = self.store.settings().await.map_err(database_error)?;
        check_visit(visit, &lead, &settings, now)?;

        let alert = NewAlert {
            reason: VISIT_BOOKED.to_string(),
            summary: visit_text(visit),
            created_at: now,
        };
        let booking = self
            .store
            .book_visit(self.lead_id, visit, &alert)
            .await
            .map_err(database_error)?;
        let alert_reason = match booking {
            Booking::Booked => VISIT_BOOKED,
            Booking::Requested => VISIT_REQUESTED,
            Booking::Refused => VISIT_REFUSED,
            Booking::AlreadyBooked | Booking::NotAvailable(_) => return Ok(booking),
        };
        println!("{}", alert_line(self.lead_id, alert_reason));
        Ok(booking)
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
        println!("{}", alert_line(self.lead_id, &alert.reason));

        Ok(Success::new(
            "alerted",
            json!({ "status": "The salesperson has been told." }),
        ))
    }
}

/// The project with this exact name.
fn find_project<'a>(args: &Value, all: &'a [Project]) -> Option<&'a Project> {
    by_name(all, args["project_name"].as_str().unwrap_or_default())
}

/// Buyers often write "Lake View" for "Demo Lake View". Only used to answer questions, and
/// only if exactly one project fits.
fn find_by_part<'a>(args: &Value, all: &'a [Project]) -> Option<&'a Project> {
    let wanted = one_line(args["project_name"].as_str().unwrap_or_default()).to_lowercase();
    if wanted.chars().count() < MIN_NAME_PART {
        return None;
    }
    let mut found = all
        .iter()
        .filter(|project| project.name.to_lowercase().contains(&wanted));
    found.next().filter(|_| found.next().is_none())
}

/// The unit type for a visit. If it is not clear which one the buyer means, the AI has to
/// ask, because we never choose for them.
fn unit_to_visit<'a>(project: &'a Project, asked: &str) -> Result<&'a Unit, String> {
    let available: Vec<&Unit> = project.available().collect();
    let asked_for = match asked.trim().is_empty() {
        true => project.units.iter().collect(),
        false => project.find_units(asked),
    };
    let fits: Vec<&Unit> = asked_for
        .iter()
        .copied()
        .filter(|unit| unit.is_available())
        .collect();
    if let [unit] = fits[..] {
        return Ok(unit);
    }
    Err(
        if available.is_empty() || (fits.is_empty() && !asked_for.is_empty()) {
            "This is sold out, so there are no visits for it. Tell the buyer, and call get_project \
         with the same unit_type to offer something else."
                .to_string()
        } else if fits.is_empty() {
            format!(
                "This project has no such unit type. It has: {}.",
                labels(&available)
            )
        } else {
            which_unit(&fits)
        },
    )
}

fn labels(units: &[&Unit]) -> String {
    let names: Vec<&str> = units.iter().map(|unit| unit.label.as_str()).collect();
    names.join("; ")
}

fn which_unit(possible: &[&Unit]) -> String {
    format!(
        "The buyer has not chosen this unit type. Never choose for them. Ask which one they \
         want to see, then send its unit_type: {}.",
        labels(possible)
    )
}

/// The AI wanted a visit to a project that the buyer didn't choose. The buyer sees the
/// ones that fit as cards.
fn not_chosen(possible: &[&Project]) -> Success {
    let shown: Vec<Project> = possible
        .iter()
        .filter_map(|project| project.only_available())
        .take(LIST_SIZE)
        .collect();
    let names: Vec<String> = shown
        .iter()
        .map(|project| format!("{} in {}", project.name, project.area))
        .collect();
    let more = possible.len() - shown.len();
    let error = match shown.as_slice() {
        [] => "The buyer has not chosen this project, and nothing available fits what they \
             said. Say so and ask what they would like to see."
            .to_string(),
        [_] => format!(
            "The buyer means another project: {}. Use that name, or ask if it is right.",
            names[0]
        ),
        _ => format!(
            "More than one project fits and the buyer has not chosen one. Never choose for \
             them. They see these as cards, so ask only which one they want: {}{}.",
            names.join("; "),
            match more {
                0 => String::new(),
                more => format!("; and {more} more"),
            }
        ),
    };
    Success {
        note: format!("not chosen, {} fit", possible.len()),
        cards: match shown.len() {
            1 => vec![],
            _ => shown.iter().map(|p| Card::project(p, &[])).collect(),
        },
        output: json!({ "error": error }),
    }
}

/// What to offer when a search found nothing.
fn closest(
    search: &Search,
    all: &[Project],
    fields: &[CustomField],
    wanted: &[u32],
    failed_searches: u32,
) -> Success {
    let closest = search.closest(all, fields);
    let options: Vec<Value> = closest
        .iter()
        .map(|option| {
            let mut json = project_json(&option.project);
            json["differences"] = json!(option.differences);
            json
        })
        .collect();

    let mut next_step = match closest.is_empty() {
        true => "Nothing is available right now. Say so.",
        false => {
            "There is no exact match. The buyer sees closest_options as cards. Say \
             clearly that they are not an exact match and how they differ, using \
             differences. For another area say \"in other areas\", never nearby. Don't ask \
             again for the area, BHK or budget."
        }
    }
    .to_string();
    if closest.is_empty() || failed_searches >= SEARCHES_BEFORE_CALL {
        next_step.push_str(
            " Also offer a call from the sales team, unless the buyer already said no \
             to it or alerts_sent has wants_person.",
        );
    }
    Success {
        note: format!("no match, {} closest", closest.len()),
        cards: closest.iter().map(|c| Card::closest(c, wanted)).collect(),
        output: json!({
            "matches": [], "closest_options": options, "next_step": next_step
        }),
    }
}

/// What the Confirm button sends. static/chat.js builds the same text.
pub fn confirm_text(visit: &Visit) -> String {
    format!("Yes, please book my visit to {}.", visit_text(visit))
}

/// For the terminal.
fn booking_note(booking: &Booking) -> &'static str {
    match booking {
        Booking::Booked => "booked",
        Booking::Requested => "requested",
        Booking::Refused => "refused",
        Booking::AlreadyBooked => "already booked",
        Booking::NotAvailable(Availability::SoldOut) => "sold out",
        Booking::NotAvailable(_) => "not available",
    }
}

/// The reply to the Confirm button. None if the AI has to explain it.
fn booking_text(booking: Booking, visit: &Visit) -> Option<String> {
    let details = visit_text(visit);
    Some(match booking {
        Booking::Booked => {
            format!("Your site visit is booked: {details}. Our sales team has the details.")
        }
        Booking::Requested => format!(
            "Your site visit is requested: {details}. It is not booked yet. Our sales team \
             will confirm it with you."
        ),
        Booking::Refused => "Sorry, this visit could not be booked. Our sales team has been \
             told and will help you."
            .to_string(),
        Booking::NotAvailable(Availability::SoldOut) => format!(
            "Sorry, {} at {} is now sold out, so the visit is not booked. Would you like to \
             see what else we have?",
            visit.unit, visit.project_name
        ),
        // Never the name of a Hidden one.
        Booking::NotAvailable(_) => "Sorry, that property is no longer available, so the \
             visit is not booked. Would you like to see other projects?"
            .to_string(),
        Booking::AlreadyBooked => return None,
    })
}

/// True if the message is a question or shows doubt, so it can't count as a yes.
fn is_unclear(text: &str) -> bool {
    let text = text.to_lowercase().replace('’', "'");
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || ",.!;:।".contains(c))
        .filter(|word| !word.is_empty())
        .collect();

    text.contains(['?', '？'])
        || words.iter().any(|word| UNCLEAR_WORDS.contains(word))
        || words
            .first()
            .is_some_and(|word| UNCLEAR_FIRST_WORDS.contains(word))
        || UNCLEAR_PHRASES.iter().any(|phrase| text.contains(phrase))
}

/// Why a pending visit can't be booked any more, for the AI.
fn not_available(status: Availability) -> String {
    match status {
        Availability::SoldOut => {
            "Not booked: this is now sold out. Tell the buyer, and call get_project with the \
             same unit_type to offer something else."
        }
        _ => {
            "Not booked: that property is not available any more. Say only that, \
             without its name or a reason, and offer to look for other projects."
        }
    }
    .to_string()
}

/// The rules for any visit, used both when it is proposed and when it is booked.
fn check_visit(
    visit: &Visit,
    lead: &Lead,
    settings: &Settings,
    now: NaiveDateTime,
) -> Result<(), String> {
    let today = now.date();
    if visit.date <= today {
        return Err(format!("date must be after today ({today})."));
    }
    settings.check_visit(visit.date, visit.time)?;
    // Visits that already happened don't count, so the buyer can go again.
    let existing = lead.visits.iter().find(|v| {
        v.project_id == visit.project_id && v.date >= today && v.state != VisitState::Refused
    });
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
    let visits = |state| -> Vec<Value> {
        let visits = lead.visits.iter().filter(|visit| visit.state == state);
        visits.map(visit_json).collect()
    };
    let alerts: Vec<&str> = lead
        .alerts
        .iter()
        .filter(|a| a.done_at.is_none())
        .map(|a| a.reason.as_str())
        .collect();

    json!({
        "contact": lead.contact,
        "requirements": lead.requirements,
        "answers": lead.answers,
        "booked_visits": visits(VisitState::Booked),
        "requested_visits": visits(VisitState::Requested),
        "pending_visit": lead.recent_proposal(now).map(|p| visit_json(&p.visit)),
        "alerts_sent": alerts,
        "ad_project": lead.origin.ad_project
    })
}

/// A project for the AI. Missing details are null, so the AI can see they are unknown.
fn project_json(project: &Project) -> Value {
    json!({
        "name": project.name,
        "project_type": project.kind.name(),
        "area": project.area,
        "city": project.city,
        "address": project.address,
        "status": project.stage.map(|stage| stage.name()),
        "possession_date": project.possession_date.map(long_date),
        "rera_number": project.rera,
        "description": project.description,
        "amenities": match project.amenities.is_empty() {
            true => Value::Null,
            false => json!(project.amenities),
        },
        "unit_types": units_json(&project.units),
    })
}

fn units_json(units: &[Unit]) -> Value {
    let units = units.iter().map(|unit| {
        let features: serde_json::Map<String, Value> = unit
            .features
            .iter()
            .map(|f| (f.field.name.clone(), json!(f.value)))
            .collect();
        let mut json = json!({
            "unit_type": unit.label,
            "type": unit.kind.name(),
            "price": unit.price(),
            "size_sqft": unit.size_sqft,
            "features": features,
            "availability": unit.status.name(),
        });
        // Left out for shops and so on, so nobody asks for it.
        if unit.kind.has_bhk() {
            json["bhk"] = json!(unit.bhk);
        }
        if let Some(left) = unit.units_left {
            json["units_left"] = json!(left);
        }
        json
    });
    units.collect()
}

/// Describes the tools to the AI. The AI never runs them, it only asks us to.
pub fn definitions() -> Vec<Tool> {
    let kind = json!({
        "type": "string",
        "enum": Kind::ALL.map(|kind| kind.name()),
        "description": "Type of unit"
    });
    let area = json!({ "type": "string", "description": "Area or city, e.g. Baner" });
    let bhk = json!({ "type": "integer", "description": "Number of bedrooms, e.g. 2" });
    let budget = json!({
        "type": "string",
        "description": "Maximum budget, copied as the buyer wrote it, e.g. 90 lakh, 1.2 cr, \
            8845000 or 90,00,000. Never convert or round it."
    });

    vec![
        Tool {
            name: "get_lead",
            description: "Get the current buyer's contact details, saved requirements, visits and alerts.",
            parameters: None,
        },
        Tool {
            name: "search_projects",
            description: "Find projects in one area with unit types that start at or below a \
                maximum price. Each project comes with only its matching unit types. If \
                nothing matches, it returns the closest options and how they differ. Without \
                an area or budget it shows what we have for the type or bhk. Send only what \
                the buyer told you and leave out the rest.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "type": kind,
                    "area": area,
                    "bhk": bhk,
                    "budget": budget,
                    "features": {
                        "type": "array",
                        "description": "Only features the buyer says they need, from \
                            searchable_features",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string", "description": "Exact feature name" },
                                "value": {
                                    "type": "string",
                                    "description": "For yes_no: yes or no. For text: a word to \
                                        find. For list: items with commas between them"
                                },
                                "min": { "type": "number", "description": "For numbers: at least" },
                                "max": { "type": "number", "description": "For numbers: at most" }
                            },
                            "required": ["name"]
                        }
                    }
                }
            })),
        },
        Tool {
            name: "list_projects",
            description: "Show what is available, without needing any requirements: up to 5 \
                projects with their unit types, the total number, and all areas and types we \
                have. Limit it only by what the buyer says in this message, such as type Shop \
                for: any shops? Use it when the buyer names a type of property, such as: I \
                want an individual house. Also when they ask for a list, all projects or what \
                you have, also with spelling mistakes, or after a search that found nothing.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "type": kind,
                    "area": area,
                    "bhk": bhk,
                    "more": {
                        "type": "boolean",
                        "description": "true only if the buyer wants to see more of the same list"
                    }
                }
            })),
        },
        Tool {
            name: "get_project",
            description: "Get all saved details of one project and all its unit types, to \
                answer a question about it or to say what is in it. If something is sold out, \
                it also returns what to offer instead.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "project_name": {
                        "type": "string",
                        "description": "Project name, as the buyer or search_projects gave it"
                    },
                    "unit_type": {
                        "type": "string",
                        "description": "Only if the buyer asks about one type in it, e.g. \
                            2 BHK Flat or Shop"
                    },
                    "show": {
                        "type": "boolean",
                        "description": "true only if the buyer asks what is in the project or \
                            wants to see it. They then get a card with all its unit types"
                    }
                },
                "required": ["project_name"]
            })),
        },
        Tool {
            name: "save_requirements",
            description: "Save what the buyer has told you. Send only the details they gave; \
                the others keep their saved values.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "type": kind,
                    "area": area,
                    "bhk": bhk,
                    "budget": budget
                }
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
            name: "save_answer",
            description: "Save the buyer's answer to one of the buyer_questions. A new answer \
                replaces the old one.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "The question, copied exactly from buyer_questions"
                    },
                    "answer": {
                        "type": "string",
                        "description": "What the buyer said, in a few words"
                    }
                },
                "required": ["question", "answer"]
            })),
        },
        Tool {
            name: "propose_site_visit",
            description: "Check a site visit and show it to the buyer to confirm. This does not \
                book it. The buyer must have chosen the project, the unit type, the day and \
                the time in their own words: never fill in one of them yourself. Their name \
                and phone must be saved first. Use it again for any change.",
            parameters: Some(json!({
                "type": "object",
                "properties": {
                    "project_name": {
                        "type": "string",
                        "description": "Exact project name from search_projects"
                    },
                    "unit_type": {
                        "type": "string",
                        "description": "The unit_type the buyer wants to see, from a tool \
                            result. Leave it out if the buyer has not said it"
                    },
                    "date_words": {
                        "type": "string",
                        "description": "The buyer's own words for the day, copied exactly \
                            from their message and not converted or translated, e.g. \
                            tomorrow, Saturday or 26 Dec. Leave it out if they gave none"
                    },
                    "time_words": {
                        "type": "string",
                        "description": "The buyer's own words for the time, copied exactly, \
                            e.g. at 11 am, 4 baje or 3pm. Leave it out if they gave none"
                    }
                },
                "required": ["project_name"]
            })),
        },
        Tool {
            name: "book_site_visit",
            description: "Book the pending visit, exactly as proposed. Use only after the buyer \
                clearly said yes to it in a later message. Never use it when they asked a \
                question or are unsure.",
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
fn alert_line(lead_id: u32, reason: &str) -> String {
    format!("[ALERT] Lead {lead_id} | {reason}")
}

/// Puts text on one line, so a message can't fake an extra [ALERT] or [tool] line.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn visit_text(visit: &Visit) -> String {
    format!(
        "{} ({}) on {} at {}",
        visit.project_name,
        visit.unit,
        long_date(visit.date),
        visit.time.format("%H:%M")
    )
}

/// A visit for the AI. Sold out is told openly, but a Hidden project loses its name here.
fn visit_json(visit: &Visit) -> Value {
    let mut json = json!({
        "project_name": visit.project_name,
        "unit_type": visit.unit,
        "date": long_date(visit.date),
        "time": visit.time.format("%H:%M").to_string()
    });
    match visit.status {
        Availability::Available => {}
        Availability::SoldOut => json["availability"] = json!("Sold out"),
        Availability::Hidden => {
            json["project_name"] = Value::Null;
            json["unit_type"] = Value::Null;
            json["availability"] = json!("Not available");
        }
    }
    json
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
pub fn parse_phone(value: &Value) -> Result<String, String> {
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

fn parse_kind(value: &Value) -> Result<Kind, String> {
    value.as_str().and_then(Kind::from_name).ok_or(format!(
        "type must be one of: {}.",
        Kind::ALL.map(|kind| kind.name()).join(", ")
    ))
}

/// Turns the features the AI sent into search rules for the builder's own fields.
fn parse_wishes(value: &Value, fields: &[CustomField]) -> Result<Vec<FeatureWish>, String> {
    let wishes = match value {
        Value::Null => return Ok(vec![]),
        Value::Array(wishes) => wishes,
        _ => return Err("features must be a list.".to_string()),
    };
    wishes
        .iter()
        .map(|wish| {
            let name = wish["name"].as_str().unwrap_or_default();
            let field = fields
                .iter()
                .find(|field| field.active && field.searchable && same(&field.name, name))
                .ok_or(
                    "A feature is not in searchable_features, so buyers can't search by it. \
                     Search without it and use the details of the results.",
                )?;
            Ok(FeatureWish {
                field_id: field.id,
                wish: parse_wish(wish, field.kind)?,
            })
        })
        .collect()
}

fn parse_wish(wish: &Value, kind: FieldKind) -> Result<Wish, String> {
    let text = wish["value"].as_str().unwrap_or_default().trim();
    match kind {
        FieldKind::Number => {
            // Accept an exact number in value too, sent as a number or as text.
            let exact = wish["value"].as_f64().or_else(|| text.parse().ok());
            let (min, max) = (
                wish["min"].as_f64().or(exact),
                wish["max"].as_f64().or(exact),
            );
            if min.is_none() && max.is_none() {
                return Err("A number feature needs min or max.".to_string());
            }
            Ok(Wish::Number { min, max })
        }
        FieldKind::YesNo => {
            let yes = wish["value"]
                .as_bool()
                .or(match text.to_lowercase().as_str() {
                    "yes" | "true" => Some(true),
                    "no" | "false" => Some(false),
                    _ => None,
                });
            yes.map(Wish::YesNo)
                .ok_or("A yes_no feature needs the value yes or no.".to_string())
        }
        FieldKind::Text if !text.is_empty() => Ok(Wish::Text(text.to_string())),
        FieldKind::List if !text.is_empty() => Ok(Wish::List(split_list(text))),
        _ => Err("This feature needs a value.".to_string()),
    }
}

/// "Gym, Pool" becomes ["Gym", "Pool"].
pub fn split_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(one_line)
        .filter(|item| !item.is_empty())
        .collect()
}

fn parse_bhk(value: &Value) -> Result<u8, String> {
    whole_number(value)
        .filter(|n| (1..=MAX_BHK).contains(n))
        .map(|n| n as u8) // safe: checked to be 10 or less
        .ok_or(format!("bhk must be a whole number from 1 to {MAX_BHK}."))
}

/// In rupees. The text of the error never repeats what the buyer wrote.
fn budget(value: &Value) -> Result<u64, String> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    };
    parse_budget(&text).ok_or(
        "The budget is not clear. If the buyer wrote lakh or crore, send that word too. \
         Otherwise ask in simple words, such as: Is that 90 lakh? Never ask for a whole \
         number or a special format."
            .to_string(),
    )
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
        for wrong in [json!(null), json!(-90), json!(90), json!("90"), json!([])] {
            assert!(!budget(&wrong).unwrap_err().is_empty(), "accepted {wrong}");
        }
        assert_eq!(parse_bhk(&json!(2.0)), Ok(2));
        assert_eq!(budget(&json!(8_845_000)), Ok(8_845_000));
        assert_eq!(budget(&json!("90L")), Ok(9_000_000));
    }

    #[test]
    fn questions_and_doubts_are_not_a_yes() {
        for text in [
            "Ok, but is there parking?",
            "is there parking",
            "yes but what about parking",
            "I'm not sure",
            "Let me ask my wife",
            "Maybe tomorrow",
            "I don’t know",
            "No, thanks",
            "parking hai kya",
            "sochna padega",
            "शायद",
            "पार्किंग है क्या",
        ] {
            assert!(is_unclear(text), "accepted {text}");
        }
        for text in [
            "Yes",
            "ok book it",
            "Haan, kar do",
            "हाँ",
            "Sure, please do",
            "Yes, please book my visit to Demo Lake View on Thursday, 24 December 2026 at 16:30.",
        ] {
            assert!(!is_unclear(text), "refused {text}");
        }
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
        assert_eq!(alert_line(5, &alert.reason), "[ALERT] Lead 5 | upset");
    }

    #[test]
    fn the_page_sends_the_same_confirm_text() {
        let page = include_str!("../static/chat.js");
        let text = "Yes, please book my visit to ${card.project_name}${unit} on ${card.date} at ${card.time}.";
        assert!(page.contains("const unit = card.unit ? ` (${card.unit})` : \"\";"));
        assert!(page.contains(text));
        let visit = Visit {
            project_name: "Demo Lake View".to_string(),
            project_id: 3,
            state: VisitState::Requested,
            unit: "2 BHK Flat".to_string(),
            unit_id: 3,
            status: Availability::Available,
            date: "2026-12-24".parse().unwrap(),
            time: "11:00:00".parse().unwrap(),
            list: PropertyList::Current,
        };
        let expected = "Yes, please book my visit to Demo Lake View (2 BHK Flat) on Thursday, \
             24 December 2026 at 11:00.";
        assert_eq!(confirm_text(&visit), expected);
        assert!(!is_unclear(expected));
    }
}
