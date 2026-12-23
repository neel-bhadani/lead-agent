//! The Properties pages of the dashboard, and the builder's custom features.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;

use crate::cards::{price_text, size_text};
use crate::connector::Connector;
use crate::dashboard::{Layout, MissingPage, Saved, check_form, page, problem, start};
use crate::form::{self, Errors, FormData};
use crate::money::parse_lakh;
use crate::projects::{
    Availability, CustomField, Feature, FieldKind, FieldValue, Kind, LAKH, Project, same,
};
use crate::store::{LeadStore, PropertyStore, StoreError};
use crate::tools::{one_line, split_list};
use crate::users::Role;
use crate::web::{App, WebModel};

const MAX_FIELDS: usize = 40;
const NAME_USED: &str = "This name is already used. Please choose another one.";

#[derive(Template)]
#[template(path = "properties.html")]
struct PropertiesPage {
    layout: Layout,
    /// True if the properties are copies from the CRM.
    from_crm: bool,
    /// Only owners can change properties, and never the copies from a CRM.
    can_edit: bool,
    rows: Vec<PropertyRow>,
    saved: bool,
}

struct PropertyRow {
    id: u32,
    name: String,
    status: Availability,
    kind: &'static str,
    area: String,
    bhk: String,
    size: String,
    price: String,
    possession: String,
}

impl From<Project> for PropertyRow {
    fn from(p: Project) -> Self {
        let or_dash = |value: Option<String>| value.unwrap_or("–".to_string());
        Self {
            id: p.id,
            name: p.name,
            status: p.status,
            kind: p.kind.name(),
            area: p.area,
            bhk: or_dash(p.bhk.map(|n| n.to_string())),
            size: or_dash(p.size_sqft.map(size_text)),
            price: price_text(p.price_rupees),
            possession: or_dash(
                p.possession_date
                    .map(|date| date.format("%-d %b %Y").to_string()),
            ),
        }
    }
}

#[derive(Template)]
#[template(path = "property.html")]
struct PropertyPage {
    layout: Layout,
    from_crm: bool,
    /// Only owners can change properties, and never the copies from a CRM.
    can_edit: bool,
    /// None for a new property.
    id: Option<u32>,
    form: PropertyForm,
    kinds: [Kind; 5],
    statuses: [Availability; 3],
    errors: Vec<String>,
}

/// The form as text, so a mistake can be shown again exactly as it was typed.
#[derive(Default)]
struct PropertyForm {
    name: String,
    status: String,
    kind: String,
    area: String,
    price_lakh: String,
    size_sqft: String,
    bhk: String,
    possession_date: String,
    features: Vec<FeatureInput>,
}

struct FeatureInput {
    field: CustomField,
    value: String,
}

impl PropertyForm {
    fn of(project: Option<Project>, fields: Vec<CustomField>) -> Self {
        let saved = |field: &CustomField| {
            let features = &project.as_ref()?.features;
            let feature = features.iter().find(|f| f.field.id == field.id)?;
            Some(match &feature.value {
                FieldValue::YesNo(yes) => if *yes { "yes" } else { "no" }.to_string(),
                value => value.to_string(),
            })
        };
        let features = fields
            .into_iter()
            .filter(|field| field.active)
            .map(|field| FeatureInput {
                value: saved(&field).unwrap_or_default(),
                field,
            })
            .collect();
        let Some(project) = project else {
            return Self {
                status: Availability::Available.name().to_string(),
                features,
                ..Self::default()
            };
        };
        let text = |number: Option<u32>| number.map(|n| n.to_string()).unwrap_or_default();
        Self {
            name: project.name,
            status: project.status.name().to_string(),
            kind: project.kind.name().to_string(),
            area: project.area,
            price_lakh: (project.price_rupees as f64 / LAKH as f64).to_string(),
            size_sqft: text(project.size_sqft),
            bhk: text(project.bhk.map(u32::from)),
            possession_date: project
                .possession_date
                .map(|date| date.to_string())
                .unwrap_or_default(),
            features,
        }
    }

    /// `old` is the property as it is saved now.
    fn from_data(data: &FormData, fields: Vec<CustomField>, old: Option<Project>) -> Self {
        let mut features = Self::of(old, fields).features;
        for input in &mut features {
            let name = format!("field_{}", input.field.id);
            // A feature that was switched on after the page was opened is not in the
            // form. Then the saved value stays.
            if data.has(&name) {
                input.value = data.get(&name);
            }
        }
        Self {
            name: one_line(&data.get("name")),
            status: data.get("status"),
            kind: data.get("kind"),
            area: one_line(&data.get("area")),
            price_lakh: data.get("price_lakh"),
            size_sqft: data.get("size_sqft"),
            bhk: data.get("bhk"),
            possession_date: data.get("possession_date"),
            features,
        }
    }

    /// Returns the property, or everything that is wrong.
    fn check(&self) -> Result<Project, Vec<String>> {
        let mut errors = Errors::default();
        errors.check(!self.name.is_empty(), "Name is needed.");
        errors.short("Name", &self.name, 80);
        errors.check(!self.area.is_empty(), "Area is needed.");
        errors.short("Area", &self.area, 80);
        let status = errors.need(Availability::from_name(&self.status), "Choose a status.");
        let kind = errors.need(Kind::from_name(&self.kind), "Choose a type.");
        let price = errors.need(
            parse_lakh(&self.price_lakh),
            "Price must be in lakh rupees, from 1 to 10,000, such as 85 or 88.45.",
        );

        let mut optional = |text: &str, max, message: &str| match text {
            "" => None,
            text => errors.need(whole_number(text, max), message),
        };
        let size_sqft = optional(
            &self.size_sqft,
            10_000_000,
            "Size must be a whole number of square feet.",
        );
        let bhk = optional(&self.bhk, 10, "BHK must be a whole number from 1 to 10.");
        if let Some(kind) = kind {
            errors.check(
                bhk.is_none() || kind.has_bhk(),
                "Only flats and villas have a BHK. Please leave it empty.",
            );
        }
        let possession_date = match self.possession_date.as_str() {
            "" => None,
            text => errors.need(form::date(text), "Possession date is not a real date."),
        };

        let mut features = Vec::new();
        for input in self.features.iter().filter(|input| !input.value.is_empty()) {
            match feature_value(input.field.kind, &input.value) {
                Ok(value) => features.push(Feature {
                    field: input.field.clone(),
                    value,
                }),
                Err(message) => errors.check(false, format!("{} {message}", input.field.name)),
            }
        }

        match (status, kind, price) {
            (Some(status), Some(kind), Some(price_rupees)) if errors.0.is_empty() => Ok(Project {
                id: 0, // the page's address has the real one
                name: self.name.clone(),
                status,
                area: self.area.clone(),
                kind,
                bhk: bhk.map(|n| n as u8), // safe: checked to be 10 or less
                price_rupees,
                size_sqft,
                possession_date,
                features,
            }),
            _ => Err(errors.0),
        }
    }
}

fn whole_number(text: &str, max: u32) -> Option<u32> {
    text.parse().ok().filter(|n| (1..=max).contains(n))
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
        FieldKind::YesNo => match text {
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

pub async fn list<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<Saved>,
) -> Response {
    let (layout, store) = match start(&app, &cookies, Role::Staff, "properties").await {
        Ok(start) => (start.layout, start.store),
        Err(response) => return *response,
    };
    let from_crm = match store.properties_are_read_only().await {
        Ok(from_crm) => from_crm,
        Err(error) => return problem(&error),
    };
    match store.all_projects().await {
        Ok(projects) => page(
            StatusCode::OK,
            PropertiesPage {
                can_edit: layout.owner && !from_crm,
                layout,
                from_crm,
                rows: projects.into_iter().map(PropertyRow::from).collect(),
                saved: query.saved,
            },
        ),
        Err(error) => problem(&error),
    }
}

pub async fn new<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    show(&app, &cookies, None).await
}

pub async fn edit<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
) -> Response {
    show(&app, &cookies, Some(id)).await
}

async fn show<M: WebModel>(app: &App<M>, cookies: &CookieJar, id: Option<u32>) -> Response {
    // Staff may look at a property, but adding one is for owners.
    let role = match id {
        Some(_) => Role::Staff,
        None => Role::Owner,
    };
    let (layout, store) = match start(app, cookies, role, "properties").await {
        Ok(start) => (start.layout, start.store),
        Err(response) => return *response,
    };
    let (project, fields) = match find(&store, id).await {
        Ok(found) => found,
        Err(error) => return problem(&error),
    };
    let from_crm = match store.properties_are_read_only().await {
        Ok(from_crm) => from_crm,
        Err(error) => return problem(&error),
    };
    if (id.is_some() || from_crm) && project.is_none() {
        return page(StatusCode::NOT_FOUND, MissingPage { layout });
    }
    let template = PropertyPage {
        can_edit: layout.owner && !from_crm,
        layout,
        from_crm,
        id,
        form: PropertyForm::of(project, fields),
        kinds: Kind::ALL,
        statuses: Availability::ALL,
        errors: vec![],
    };
    page(StatusCode::OK, template)
}

/// The property with this id, if there is one, and all custom fields.
async fn find(
    store: &Connector,
    id: Option<u32>,
) -> Result<(Option<Project>, Vec<CustomField>), StoreError> {
    let projects = store.all_projects().await?;
    let project = projects.into_iter().find(|project| Some(project.id) == id);
    Ok((project, store.custom_fields().await?))
}

pub async fn create<M: WebModel>(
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
    if let Err(response) = check_form(app, cookies, Role::Owner, &data.get("csrf")).await {
        return *response;
    }
    let (layout, store) = match start(app, cookies, Role::Owner, "properties").await {
        Ok(start) => (start.layout, start.store),
        Err(response) => return *response,
    };
    match store.properties_are_read_only().await {
        Ok(false) => {}
        Ok(true) => {
            let message = "Properties come from your CRM. Please change them there.";
            return (StatusCode::FORBIDDEN, message).into_response();
        }
        Err(error) => return problem(&error),
    }
    let projects = match store.all_projects().await {
        Ok(projects) => projects,
        Err(error) => return problem(&error),
    };
    if id.is_some() && !projects.iter().any(|project| Some(project.id) == id) {
        return page(StatusCode::NOT_FOUND, MissingPage { layout });
    }
    let fields = match store.custom_fields().await {
        Ok(fields) => fields,
        Err(error) => return problem(&error),
    };

    let old = projects.iter().find(|project| Some(project.id) == id);
    let form = PropertyForm::from_data(&data, fields, old.cloned());
    let errors = match form.check() {
        // The database only notices exactly the same name, so check letter case here.
        Ok(project)
            if projects
                .iter()
                .any(|other| Some(other.id) != id && same(&other.name, &project.name)) =>
        {
            vec![NAME_USED.to_string()]
        }
        Ok(project) => match store.save_project(id, &project).await {
            Ok(true) => return Redirect::to("/dashboard/properties?saved=true").into_response(),
            Ok(false) => vec![NAME_USED.to_string()],
            Err(error) => return problem(&error),
        },
        Err(errors) => errors,
    };
    let template = PropertyPage {
        layout,
        from_crm: false,
        can_edit: true,
        id,
        form,
        kinds: Kind::ALL,
        statuses: Availability::ALL,
        errors,
    };
    page(StatusCode::UNPROCESSABLE_ENTITY, template)
}

// Custom features

#[derive(Template)]
#[template(path = "features.html")]
struct FeaturesPage {
    layout: Layout,
    fields: Vec<CustomField>,
    kinds: [FieldKind; 4],
    errors: Vec<String>,
    saved: bool,
}

pub async fn features<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(query): Query<Saved>,
) -> Response {
    show_features(&app, &cookies, vec![], query.saved).await
}

async fn show_features<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    errors: Vec<String>,
    saved: bool,
) -> Response {
    let (layout, store) = match start(app, cookies, Role::Owner, "properties").await {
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

pub async fn add_feature<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    save_feature(&app, &cookies, None, FormData(data)).await
}

pub async fn update_feature<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    save_feature(&app, &cookies, Some(id), FormData(data)).await
}

async fn save_feature<M: WebModel>(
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
                return Redirect::to("/dashboard/properties/features?saved=true").into_response();
            }
            Ok(false) => errors.check(false, NAME_USED),
            Err(error) => return problem(&error),
        }
    }
    show_features(app, cookies, errors.0, false).await
}
