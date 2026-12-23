//! The builder's custom features: the page to change the list, and their inputs in the
//! form of a unit type.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;

use crate::dashboard::{Layout, Saved, check_form, page, problem, start};
use crate::form::{Errors, FormData};
use crate::projects::{CustomField, Feature, FieldKind, FieldValue, same};
use crate::store::{LeadStore, ProjectStore};
use crate::tools::{one_line, split_list};
use crate::users::Role;
use crate::web::{App, WebModel};

const MAX_FIELDS: usize = 40;
const NAME_USED: &str = "This name is already used. Please choose another one.";

/// The input for one custom feature, as text.
pub struct FeatureInput {
    pub field: CustomField,
    pub value: String,
}

/// One input for each feature that is in use, filled with the values in `saved`.
pub fn inputs(fields: &[CustomField], saved: &[Feature]) -> Vec<FeatureInput> {
    let value = |field: &CustomField| {
        let feature = saved.iter().find(|f| f.field.id == field.id)?;
        Some(match &feature.value {
            FieldValue::YesNo(yes) => if *yes { "yes" } else { "no" }.to_string(),
            value => value.to_string(),
        })
    };
    fields
        .iter()
        .filter(|field| field.active)
        .map(|field| FeatureInput {
            value: value(field).unwrap_or_default(),
            field: field.clone(),
        })
        .collect()
}

pub fn check_inputs(inputs: &[FeatureInput], errors: &mut Errors) -> Vec<Feature> {
    let mut features = Vec::new();
    for input in inputs.iter().filter(|input| !input.value.is_empty()) {
        match feature_value(input.field.kind, &input.value) {
            Ok(value) => features.push(Feature {
                field: input.field.clone(),
                value,
            }),
            Err(message) => errors.check(false, format!("{} {message}", input.field.name)),
        }
    }
    features
}

fn feature_value(kind: FieldKind, text: &str) -> Result<FieldValue, &'static str> {
    if text.chars().count() > 200 {
        return Err("can have at most 200 characters.");
    }
    match kind {
        FieldKind::Text => Ok(FieldValue::Text(one_line(text))),
        FieldKind::Number => text
            .parse()
            .ok()
            .filter(|number: &f64| number.is_finite())
            .map(FieldValue::Number)
            .ok_or("must be a number."),
        FieldKind::YesNo => match text.to_lowercase().as_str() {
            "yes" => Ok(FieldValue::YesNo(true)),
            "no" => Ok(FieldValue::YesNo(false)),
            _ => Err("must be yes or no."),
        },
        FieldKind::List => match split_list(text) {
            items if items.is_empty() => Err("needs at least one item."),
            items => Ok(FieldValue::List(items)),
        },
    }
}

// The page

#[derive(Template)]
#[template(path = "features.html")]
struct FeaturesPage {
    layout: Layout,
    fields: Vec<CustomField>,
    kinds: [FieldKind; 4],
    errors: Vec<String>,
    saved: bool,
}

pub async fn show<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<Saved>,
) -> Response {
    show_all(&app, &cookies, vec![], query.saved).await
}

async fn show_all<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    errors: Vec<String>,
    saved: bool,
) -> Response {
    let (layout, store) = match start(app, cookies, Role::Owner, "projects").await {
        Ok(start) => (start.layout, start.store),
        Err(response) => return *response,
    };
    let fields = match store.custom_fields().await {
        Ok(fields) => fields,
        Err(error) => return problem(&error),
    };
    let status = if errors.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    let template = FeaturesPage {
        layout,
        fields,
        kinds: FieldKind::ALL,
        errors,
        saved,
    };
    page(status, template)
}

pub async fn add<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    save(&app, &cookies, None, FormData(data)).await
}

pub async fn update<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    save(&app, &cookies, Some(id), FormData(data)).await
}

async fn save<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    id: Option<u32>,
    data: FormData,
) -> Response {
    let store = match check_form(app, cookies, Role::Owner, &data.get("csrf")).await {
        Ok(login) => login.store,
        Err(response) => return *response,
    };
    let fields = match store.custom_fields().await {
        Ok(fields) => fields,
        Err(error) => return problem(&error),
    };
    let old = fields.iter().find(|field| Some(field.id) == id);

    let name = one_line(&data.get("name"));
    let mut errors = Errors::default();
    errors.check(!name.is_empty(), "Name is needed.");
    errors.short("Name", &name, 40);
    errors.check(
        id.is_none() || old.is_some(),
        "This feature doesn't exist any more.",
    );
    errors.check(
        id.is_some() || fields.len() < MAX_FIELDS,
        format!("There can be at most {MAX_FIELDS} features."),
    );
    errors.check(
        !fields
            .iter()
            .any(|field| Some(field.id) != id && same(&field.name, &name)),
        NAME_USED,
    );
    let kind = match old {
        Some(field) => Some(field.kind),
        None => errors.need(FieldKind::from_key(&data.get("kind")), "Choose a type."),
    };
    if let (Some(kind), true) = (kind, errors.0.is_empty()) {
        let field = CustomField {
            id: 0,
            name,
            kind,
            searchable: !data.get("searchable").is_empty(),
            // A new feature is always on.
            active: id.is_none() || !data.get("active").is_empty(),
        };
        match store.save_field(id, &field).await {
            Ok(true) => {
                return Redirect::to("/dashboard/projects/features?saved=true").into_response();
            }
            Ok(false) => errors.check(false, NAME_USED),
            Err(error) => return problem(&error),
        }
    }
    show_all(app, cookies, errors.0, false).await
}
