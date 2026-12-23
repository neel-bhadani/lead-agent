//! The Connection page of the dashboard: Built-in or Connected, and how to reach the CRM.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;

use crate::crm::{self, Connection, Mapping, QueueItem, SLOTS};
use crate::dashboard::{Layout, check_form, page, problem, start, when};
use crate::form::{Errors, FormData};
use crate::projects::CustomField;
use crate::web::{App, WebModel, WebStore};

const MAX_NAME: usize = 60;

/// One input of the mapping, with what was typed.
struct Input {
    name: String,
    label: String,
    needed: bool,
    value: String,
    /// The fake CRM's name for it, for the "Fill in" button.
    fake: &'static str,
}

struct Group {
    title: &'static str,
    hint: &'static str,
    inputs: Vec<Input>,
}

/// The form as text, so a mistake can be shown again exactly as it was typed.
struct ConnectionForm {
    connected: bool,
    url: String,
    rupees: bool,
    groups: Vec<Group>,
    features: Vec<Input>,
}

impl ConnectionForm {
    /// `value` gives the text for an input's name.
    fn new(
        connected: bool,
        url: String,
        rupees: bool,
        fields: &[CustomField],
        value: impl Fn(&str) -> String,
    ) -> Self {
        let groups = crm::GROUPS.map(|title| Group {
            title,
            hint: match title {
                crm::PATHS => "The part after the CRM address, such as v1/projects.",
                crm::PROPERTIES => "Buyers never see a property with any other status word.",
                _ => "",
            },
            inputs: SLOTS
                .iter()
                .filter(|slot| slot.group == title)
                .map(|slot| Input {
                    name: slot.key.to_string(),
                    label: slot.label.to_string(),
                    needed: slot.needed,
                    value: value(slot.key),
                    fake: slot.fake,
                })
                .collect(),
        });
        let features = fields.iter().filter(|field| field.active).map(|field| {
            let name = format!("feature_{}", field.id);
            Input {
                value: value(&name),
                name,
                label: field.name.clone(),
                needed: false,
                fake: match field.name.as_str() {
                    "Parking spaces" => "parking_slots",
                    "Garden" => "has_garden",
                    _ => "",
                },
            }
        });
        Self {
            connected,
            url,
            rupees,
            groups: groups.into(),
            features: features.collect(),
        }
    }

    fn of(connection: &Connection, fields: &[CustomField]) -> Self {
        let mapping = &connection.mapping;
        let url = connection.url.clone();
        Self::new(connection.connected, url, mapping.rupees, fields, |name| {
            let feature = name.strip_prefix("feature_").and_then(|id| id.parse().ok());
            match feature {
                Some(id) => mapping.features.get(&id),
                None => mapping.names.get(name),
            }
            .cloned()
            .unwrap_or_default()
        })
    }

    fn from_data(data: &FormData, fields: &[CustomField]) -> Self {
        Self::new(
            data.get("mode") == "connected",
            data.get("url"),
            data.get("price_unit") == "rupees",
            fields,
            |name| data.get(name),
        )
    }

    /// `complete` is false when only the mode is set back to Built-in: then an
    /// unfinished mapping may be kept.
    fn check(&self, complete: bool, old: &Connection) -> Result<Connection, Vec<String>> {
        let mut errors = Errors::default();
        let mut mapping = Mapping {
            rupees: self.rupees,
            features: old.mapping.features.clone(),
            ..Mapping::default()
        };

        let url = if self.url.is_empty() && !complete {
            String::new()
        } else {
            crm::check_address(&self.url).unwrap_or_else(|error| {
                errors.check(false, error);
                String::new()
            })
        };
        for group in &self.groups {
            for input in &group.inputs {
                let label = format!("{}: {}", group.title, input.label);
                errors.check(
                    !(complete && input.needed && input.value.is_empty()),
                    format!("{label} is needed."),
                );
                errors.short(&label, &input.value, MAX_NAME);
                if group.title == crm::PATHS {
                    let simple = |c: char| c.is_ascii_alphanumeric() || "-_/.".contains(c);
                    errors.check(
                        input.value.chars().all(simple) && !input.value.contains(".."),
                        format!("{label} can only have letters, numbers and - _ . /"),
                    );
                }
                if !input.value.is_empty() {
                    mapping
                        .names
                        .insert(input.name.clone(), input.value.clone());
                }
            }
            // Two of our details in one CRM field would overwrite each other. The two
            // status words must differ too.
            let mut used: Vec<_> = group.inputs.iter().map(|input| &input.value).collect();
            used.retain(|value| !value.is_empty());
            used.sort();
            errors.check(
                group.title == crm::PATHS || used.windows(2).all(|pair| pair[0] != pair[1]),
                format!("{}: the same name is used twice.", group.title),
            );
        }
        for input in &self.features {
            let id = input.name.trim_start_matches("feature_").parse();
            let Ok(id) = id else { continue };
            errors.short(&input.label, &input.value, MAX_NAME);
            if input.value.is_empty() {
                mapping.features.remove(&id);
            } else {
                mapping.features.insert(id, input.value.clone());
            }
        }

        if errors.0.is_empty() {
            Ok(Connection {
                connected: self.connected,
                url,
                mapping,
                ..Connection::default()
            })
        } else {
            Err(errors.0)
        }
    }
}

struct QueueRow {
    what: &'static str,
    lead_id: u32,
    failed: bool,
    attempts: u32,
    next_try: String,
    error: String,
}

#[derive(Template)]
#[template(path = "connection.html")]
struct ConnectionPage {
    layout: Layout,
    form: ConnectionForm,
    /// What is really saved and in use now.
    connected: bool,
    has_key: bool,
    last_sync: Option<String>,
    sync_ok: bool,
    sync_note: String,
    queue: Vec<QueueRow>,
    /// Changes for a CRM address that is not in use any more.
    other_queue: usize,
    errors: Vec<String>,
    just_saved: bool,
    /// The result of the "Test connection" button.
    test: Option<Result<String, String>>,
}

impl ConnectionPage {
    fn new(
        layout: Layout,
        now: chrono::NaiveDateTime,
        saved: &Connection,
        form: ConnectionForm,
        queue: Vec<QueueItem>,
        has_key: bool,
    ) -> Self {
        let (current, other): (Vec<_>, Vec<_>) = queue.into_iter().partition(|item| item.current);
        Self {
            layout,
            form,
            connected: saved.connected,
            has_key,
            last_sync: saved.last_sync_at.map(|at| when(at, now)),
            sync_ok: saved.sync_ok,
            sync_note: saved.sync_note.clone(),
            queue: current
                .into_iter()
                .map(|item| QueueRow {
                    what: match item.kind.as_str() {
                        "lead" => "Lead details",
                        "visit" => "Site visit",
                        _ => "Alert",
                    },
                    lead_id: item.lead_id,
                    failed: item.failed,
                    attempts: item.attempts,
                    next_try: match item.next_try_at {
                        _ if item.failed => "–".to_string(),
                        Some(at) if at > now => when(at, now),
                        _ => "Soon".to_string(),
                    },
                    error: item.last_error.unwrap_or_default(),
                })
                .collect(),
            other_queue: other.len(),
            errors: vec![],
            just_saved: false,
            test: None,
        }
    }
}

#[derive(serde::Deserialize)]
pub struct SavedQuery {
    #[serde(default)]
    saved: bool,
}

pub async fn show<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Query(query): Query<SavedQuery>,
) -> Response {
    match prepare(&app, &cookies, None).await {
        Ok(mut template) => {
            template.just_saved = query.saved;
            page(StatusCode::OK, template)
        }
        Err(response) => *response,
    }
}

/// The page with what is saved, or with what was typed in `data`.
async fn prepare<M: WebModel, S: WebStore>(
    app: &App<M, S>,
    cookies: &CookieJar,
    data: Option<&FormData>,
) -> Result<ConnectionPage, Box<Response>> {
    let start = start(app, cookies, "connection").await?;
    let store = &app.chat.store;
    let loaded = async {
        let fields = store.custom_fields().await?;
        Ok::<_, crate::store::StoreError>((fields, store.connection().await?, store.queue().await?))
    };
    let (fields, saved, queue) = match loaded.await {
        Ok(loaded) => loaded,
        Err(error) => return Err(Box::new(problem(&error))),
    };
    let form = match data {
        Some(data) => ConnectionForm::from_data(data, &fields),
        None => ConnectionForm::of(&saved, &fields),
    };
    let (layout, now) = (start.layout, start.now);
    let has_key = store.has_key();
    Ok(ConnectionPage::new(
        layout, now, &saved, form, queue, has_key,
    ))
}

/// The buttons "Save" and "Test connection". A test saves nothing.
pub async fn save<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    let data = FormData(data);
    if let Err(response) = check_form(&app, &cookies, &data.get("csrf")).await {
        return *response;
    }
    let mut template = match prepare(&app, &cookies, Some(&data)).await {
        Ok(template) => template,
        Err(response) => return *response,
    };
    let store = &app.chat.store;
    let old = match store.connection().await {
        Ok(old) => old,
        Err(error) => return problem(&error),
    };
    let testing = data.get("action") == "test";

    let checked = template
        .form
        .check(testing || template.form.connected, &old);
    let connection = match checked {
        Ok(connection) => connection,
        Err(errors) => {
            template.errors = errors;
            return page(StatusCode::UNPROCESSABLE_ENTITY, template);
        }
    };
    if testing {
        template.test = match store.test_connection(&connection).await {
            Ok(result) => Some(result.map_err(|error| error.to_string())),
            Err(error) => return problem(&error),
        };
        return page(StatusCode::OK, template);
    }
    if connection.connected && !store.has_key() {
        template.errors = vec![crm::CrmError::NoKey.to_string()];
        return page(StatusCode::UNPROCESSABLE_ENTITY, template);
    }
    let saved = async {
        store.save_connection(&connection).await?;
        store.sync_now().await
    };
    match saved.await {
        Ok(()) => Redirect::to("/dashboard/connection?saved=true").into_response(),
        Err(error) => problem(&error),
    }
}

#[derive(serde::Deserialize)]
pub struct ButtonForm {
    csrf: String,
}

pub async fn sync_now<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Form(form): Form<ButtonForm>,
) -> Response {
    if let Err(response) = check_form(&app, &cookies, &form.csrf).await {
        return *response;
    }
    after(app.chat.store.sync_now().await)
}

pub async fn try_again<M: WebModel, S: WebStore>(
    State(app): State<Arc<App<M, S>>>,
    cookies: CookieJar,
    Form(form): Form<ButtonForm>,
) -> Response {
    if let Err(response) = check_form(&app, &cookies, &form.csrf).await {
        return *response;
    }
    after(app.chat.store.try_again().await)
}

fn after(result: Result<(), crate::store::StoreError>) -> Response {
    match result {
        Ok(()) => Redirect::to("/dashboard/connection").into_response(),
        Err(error) => problem(&error),
    }
}
