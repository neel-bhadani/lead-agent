//! The form to add, copy and change a unit type of a project.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum_extra::extract::cookie::CookieJar;
use serde::Deserialize;

use crate::dashboard::{Layout, MissingPage, check_form, page, problem};
use crate::features_page::{FeatureInput, check_inputs, inputs};
use crate::form::{Errors, FormData};
use crate::money::parse_lakh;
use crate::projects::{
    Availability, CustomField, Kind, LAKH, Project, ProjectType, Unit, name_units, same,
};
use crate::projects_page::{back_to, open_to_change};
use crate::store::{LeadStore, ProjectStore};
use crate::users::Role;
use crate::web::{App, WebModel};

#[derive(Template)]
#[template(path = "unit_form.html")]
struct FormPage {
    layout: Layout,
    project_id: u32,
    project_name: String,
    /// None for a new unit type.
    id: Option<u32>,
    copied: bool,
    form: UnitForm,
    kinds: [Kind; 10],
    statuses: [Availability; 3],
    errors: Vec<String>,
}

/// The form as text, so a mistake can be shown again exactly as it was typed. A CSV file
/// is checked with it too.
#[derive(Default)]
pub struct UnitForm {
    pub kind: String,
    pub bhk: String,
    pub size_sqft: String,
    pub price_from: String,
    pub price_to: String,
    pub units_left: String,
    pub status: String,
    pub features: Vec<FeatureInput>,
}

impl UnitForm {
    fn new(project: &Project, fields: &[CustomField]) -> Self {
        // The most likely one, which can be changed.
        let kind = match project.kind {
            ProjectType::Apartment | ProjectType::ResidentialBuilding => Kind::Flat.name(),
            ProjectType::IndividualHouses => Kind::House.name(),
            ProjectType::Villas => Kind::Villa.name(),
            ProjectType::RowHouses => Kind::RowHouse.name(),
            ProjectType::Plots => Kind::Plot.name(),
            _ => "",
        };
        Self {
            kind: kind.to_string(),
            status: Availability::Available.name().to_string(),
            features: inputs(fields, &[]),
            ..Self::default()
        }
    }

    fn of(unit: &Unit, fields: &[CustomField]) -> Self {
        let text = |number: Option<u32>| number.map(|n| n.to_string()).unwrap_or_default();
        let lakh = |rupees: u64| (rupees as f64 / LAKH as f64).to_string();
        Self {
            kind: unit.kind.name().to_string(),
            bhk: text(unit.bhk.map(u32::from)),
            size_sqft: text(unit.size_sqft),
            price_from: lakh(unit.price_from),
            price_to: unit.price_to.map(lakh).unwrap_or_default(),
            units_left: text(unit.units_left),
            status: unit.status.name().to_string(),
            features: inputs(fields, &unit.features),
        }
    }

    /// `old` is the unit type as it is saved now.
    fn from_data(data: &FormData, fields: &[CustomField], old: Option<&Unit>) -> Self {
        let mut features = inputs(fields, old.map_or(&[], |unit| &unit.features));
        for input in &mut features {
            let name = format!("field_{}", input.field.id);
            // A feature that was switched on after the page was opened is not in the
            // form. Then the saved value stays.
            if data.has(&name) {
                input.value = data.get(&name);
            }
        }
        Self {
            kind: data.get("kind"),
            bhk: data.get("bhk"),
            size_sqft: data.get("size_sqft"),
            price_from: data.get("price_from"),
            price_to: data.get("price_to"),
            units_left: data.get("units_left"),
            status: data.get("status"),
            features,
        }
    }

    /// Returns the unit type, or everything that is wrong. `others` are the other ones of
    /// the same project.
    pub fn check<'a>(&self, others: impl Iterator<Item = &'a Unit>) -> Result<Unit, Vec<String>> {
        let mut errors = Errors::default();
        let kinds = Kind::ALL.map(|kind| kind.name()).join(", ");
        let kind = errors.need(
            Kind::from_name(&self.kind),
            format!("Choose a unit type: {kinds}."),
        );
        let status = errors.need(
            Availability::from_name(&self.status),
            "Unit status must be Available, Sold out or Hidden.",
        );
        let price_from = errors.need(
            parse_lakh(&self.price_from),
            "Price from must be in lakh rupees, from 1 to 10,000, such as 85 or 88.45.",
        );
        let price_to = match self.price_to.as_str() {
            "" => None,
            text => errors.need(
                parse_lakh(text),
                "Price to must be in lakh rupees, such as 95, or empty.",
            ),
        };
        if let (Some(from), Some(to)) = (price_from, price_to) {
            errors.check(from < to, "Price to must be more than price from.");
        }
        let mut optional = |text: &str, min, max, message: &str| match text {
            "" => None,
            text => errors.need(whole_number(text, min, max), message),
        };
        let size_sqft = optional(
            &self.size_sqft,
            1,
            10_000_000,
            "Size must be a whole number of square feet.",
        );
        let bhk = optional(&self.bhk, 1, 10, "BHK must be a whole number from 1 to 10.");
        let units_left = optional(
            &self.units_left,
            0,
            100_000,
            "Units left must be a whole number, or empty if it isn't known.",
        );
        if let Some(kind) = kind {
            errors.check(
                bhk.is_none() || kind.has_bhk(),
                format!("{} has no BHK. Please leave it empty.", kind.name()),
            );
        }
        let features = check_inputs(&self.features, &mut errors);
        let (Some(kind), Some(status), Some(price_from), true) =
            (kind, status, price_from, errors.0.is_empty())
        else {
            return Err(errors.0);
        };
        let mut units = [Unit {
            id: 0, // the page's address has the real one
            label: String::new(),
            kind,
            bhk: bhk.map(|n| n as u8), // safe: checked to be 10 or less
            size_sqft,
            price_from,
            price_to,
            units_left,
            status,
            features,
        }];
        name_units(&mut units);
        let [unit] = units;
        // Buyers couldn't tell them apart.
        let mut others = others;
        if others.any(|other| same(&other.full_name(), &unit.full_name())) {
            let message = "This project already has a unit type with the same type, BHK, size \
                 and price. Please change one of these.";
            return Err(vec![message.to_string()]);
        }
        Ok(unit)
    }
}

fn whole_number(text: &str, min: u32, max: u32) -> Option<u32> {
    text.parse().ok().filter(|n| (min..=max).contains(n))
}

fn form_page(
    layout: Layout,
    project: &Project,
    id: Option<u32>,
    form: UnitForm,
    copied: bool,
    errors: Vec<String>,
) -> Response {
    let status = match errors.is_empty() {
        true => StatusCode::OK,
        false => StatusCode::UNPROCESSABLE_ENTITY,
    };
    let template = FormPage {
        layout,
        project_id: project.id,
        project_name: project.name.clone(),
        id,
        copied,
        form,
        kinds: Kind::ALL,
        statuses: Availability::ALL,
        errors,
    };
    page(status, template)
}

#[derive(Deserialize)]
pub struct Copy {
    copy: Option<u32>,
}

/// An empty form, or one that is filled in from another unit type. A copy is only saved
/// when the owner sends the form.
pub async fn new<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Query(query): Query<Copy>,
) -> Response {
    let (start, project) = match open_to_change(&app, &cookies, id).await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let fields = match start.store.custom_fields().await {
        Ok(fields) => fields,
        Err(error) => return problem(&error),
    };
    let copied = project
        .units
        .iter()
        .find(|unit| Some(unit.id) == query.copy);
    let form = match copied {
        Some(unit) => UnitForm::of(unit, &fields),
        None => UnitForm::new(&project, &fields),
    };
    form_page(start.layout, &project, None, form, copied.is_some(), vec![])
}

pub async fn edit<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path((id, unit_id)): Path<(u32, u32)>,
) -> Response {
    let (start, project) = match open_to_change(&app, &cookies, id).await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let fields = match start.store.custom_fields().await {
        Ok(fields) => fields,
        Err(error) => return problem(&error),
    };
    let Some(unit) = project.units.iter().find(|unit| unit.id == unit_id) else {
        let layout = start.layout;
        return page(StatusCode::NOT_FOUND, MissingPage { layout });
    };
    let form = UnitForm::of(unit, &fields);
    form_page(start.layout, &project, Some(unit_id), form, false, vec![])
}

pub async fn create<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    save(&app, &cookies, id, None, FormData(data)).await
}

pub async fn update<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path((id, unit_id)): Path<(u32, u32)>,
    Form(data): Form<Vec<(String, String)>>,
) -> Response {
    save(&app, &cookies, id, Some(unit_id), FormData(data)).await
}

async fn save<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    project_id: u32,
    unit_id: Option<u32>,
    data: FormData,
) -> Response {
    if let Err(response) = check_form(app, cookies, Role::Owner, &data.get("csrf")).await {
        return *response;
    }
    let (start, project) = match open_to_change(app, cookies, project_id).await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let fields = match start.store.custom_fields().await {
        Ok(fields) => fields,
        Err(error) => return problem(&error),
    };
    let old = project.units.iter().find(|unit| Some(unit.id) == unit_id);
    if unit_id.is_some() && old.is_none() {
        let layout = start.layout;
        return page(StatusCode::NOT_FOUND, MissingPage { layout });
    }
    let form = UnitForm::from_data(&data, &fields, old);
    let others = project.units.iter().filter(|unit| Some(unit.id) != unit_id);
    match form.check(others) {
        Ok(unit) => {
            let unit = Unit {
                id: unit_id.unwrap_or(0),
                ..unit
            };
            match start.store.save_unit(project_id, &unit).await {
                Ok(_) => back_to(project_id),
                Err(error) => problem(&error),
            }
        }
        Err(errors) => form_page(start.layout, &project, unit_id, form, false, errors),
    }
}
