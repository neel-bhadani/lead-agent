//! The Sold form on a lead's page. Only a logged-in person can use it. There is no AI
//! tool for it, and it changes nothing in a CRM. If the person says yes, one is taken from the
//! units left of our own unit type.

use std::sync::Arc;

use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::cards::price_text;
use crate::dashboard::{
    LeadPage, Login, MissingPage, check_form, load, page, prepare_lead, problem,
};
use crate::form;
use crate::money::parse_lakh;
use crate::projects::{Availability, Project};
use crate::sqlite::{NewSale, Sale};
use crate::store::{Lead, StoreError};
use crate::users::{Access, Role};
use crate::web::{App, WebModel};

const ALREADY_SOLD: &str = "This lead is already marked as sold.";

/// What the lead page shows about the sale.
#[derive(Serialize)]
pub struct SalePanel {
    pub current: Option<SaleRow>,
    /// Sales that were undone, as a record.
    pub undone: Vec<SaleRow>,
    /// Sold in a project that this person may not see. They can't change that.
    pub elsewhere: bool,
    pub projects: Vec<SoldIn>,
    /// Asked before one is taken from the units left. Until then nothing is saved.
    #[serde(skip)]
    pub question: Option<Question>,
    #[serde(skip)]
    pub form: SaleForm,
    pub today: String,
    #[serde(skip)]
    pub errors: Vec<String>,
}

/// A project and its unit types that can be chosen.
#[derive(Serialize)]
pub struct SoldIn {
    project_id: u32,
    pub name: String,
    pub units: Vec<UnitChoice>,
}

#[derive(Serialize)]
pub struct UnitChoice {
    pub id: u32,
    pub name: String,
    /// Empty if we don't know it, or if only the CRM can change it.
    left: Option<u32>,
}

#[derive(Serialize)]
pub struct Question {
    pub name: String,
    pub before: u32,
    pub after: u32,
}

#[derive(Serialize)]
pub struct SaleRow {
    pub id: u32,
    pub lead_id: u32,
    pub lead: String,
    pub text: String,
    pub marked: String,
    pub undone: String,
}

impl From<Sale> for SaleRow {
    fn from(sale: Sale) -> Self {
        let day = |date: NaiveDate| date.format("%-d %b %Y").to_string();
        // With the year, because this is a record to keep.
        let at = |at: chrono::NaiveDateTime| at.format("%-d %b %Y, %H:%M").to_string();
        let price = sale.price_rupees.map(i64::unsigned_abs);
        let price = price.map(|price| format!(" for {}", price_text(price)));
        Self {
            id: sale.id,
            lead_id: sale.lead_id,
            lead: sale.lead_name,
            text: format!(
                "{} ({}) on {}{}",
                sale.project_name,
                sale.unit,
                day(sale.sold_on),
                price.unwrap_or_default()
            ),
            marked: format!(
                "Marked as sold by {} on {}",
                sale.created_by.unwrap_or("the demo data".to_string()),
                at(sale.created_at)
            ),
            undone: match (sale.undone_by, sale.undone_at) {
                (Some(by), Some(undone_at)) => format!("Undone by {by} on {}", at(undone_at)),
                _ => String::new(),
            },
        }
    }
}

impl SalePanel {
    pub fn new(
        lead: &Lead,
        projects: &[Project],
        mut sales: Vec<Sale>,
        access: &Access,
        connected: bool,
        today: NaiveDate,
    ) -> Self {
        let mut choices: Vec<SoldIn> = projects
            .iter()
            .filter(|project| !project.units.is_empty())
            .map(|project| SoldIn {
                project_id: project.id,
                name: project.name.clone(),
                units: project
                    .units
                    .iter()
                    .map(|unit| UnitChoice {
                        id: unit.id,
                        name: match unit.status {
                            Availability::Available => unit.label.clone(),
                            status => format!("{} ({})", unit.label, status.name()),
                        },
                        left: unit.units_left.filter(|left| *left > 0 && !connected),
                    })
                    .collect(),
            })
            .collect();
        // One from the other mode that this buyer visited can be sold too.
        for visit in &lead.visits {
            let known = |choice: &SoldIn| choice.units.iter().any(|u| u.id == visit.unit_id);
            if choices.iter().any(known) {
                continue;
            }
            let unit = UnitChoice {
                id: visit.unit_id,
                name: visit.unit.clone(),
                left: None,
            };
            match choices
                .iter_mut()
                .find(|c| c.project_id == visit.project_id)
            {
                Some(choice) => choice.units.push(unit),
                None => choices.push(SoldIn {
                    project_id: visit.project_id,
                    name: visit.project_name.clone(),
                    units: vec![unit],
                }),
            }
        }
        let sold = sales.iter().any(|sale| sale.undone_at.is_none());
        sales.retain(|sale| access.allows(sale.project_id));
        let (undone, current): (Vec<_>, Vec<_>) =
            sales.into_iter().partition(|sale| sale.undone_at.is_some());
        Self {
            elsewhere: sold && current.is_empty(),
            question: None,
            current: current.into_iter().next().map(SaleRow::from),
            undone: undone.into_iter().map(SaleRow::from).collect(),
            projects: choices,
            form: SaleForm {
                sold_on: today.to_string(),
                ..SaleForm::default()
            },
            today: today.to_string(),
            errors: vec![],
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SaleForm {
    csrf: String,
    /// The unit type that was sold. It belongs to one project.
    pub unit: String,
    pub sold_on: String,
    pub price_lakh: String,
    /// The answer to the question about the units left: "yes", "no" or not asked yet.
    reduce: String,
}

impl SaleForm {
    fn chosen<'a>(&self, projects: &'a [SoldIn]) -> Option<(&'a SoldIn, &'a UnitChoice)> {
        let mut units = projects
            .iter()
            .flat_map(|project| project.units.iter().map(move |unit| (project, unit)));
        units.find(|(_, unit)| unit.id.to_string() == self.unit)
    }

    /// What to ask before the sale is saved.
    fn question(&self, projects: &[SoldIn]) -> Option<Question> {
        if matches!(self.reduce.as_str(), "yes" | "no") {
            return None;
        }
        let (project, unit) = self.chosen(projects)?;
        unit.left.map(|left| Question {
            name: format!("{}, {}", project.name, unit.name),
            before: left,
            after: left - 1, // safe: only asked for 1 or more
        })
    }

    fn check(&self, projects: &[SoldIn], today: NaiveDate) -> Result<NewSale, Vec<String>> {
        let mut errors = form::Errors::default();
        let message = "Choose the project and unit type that was sold.";
        let chosen = errors.need(self.chosen(projects), message);
        let date = form::date(&self.sold_on).filter(|date| *date <= today);
        let date = errors.need(
            date,
            "Choose the date of the sale. It can't be in the future.",
        );
        let price = match self.price_lakh.trim() {
            "" => None,
            text => errors.need(
                parse_lakh(text),
                "Sale price must be in lakh rupees, such as 85 or 88.45, or empty.",
            ),
        };
        match (chosen, date) {
            (Some((project, unit)), Some(sold_on)) if errors.0.is_empty() => Ok(NewSale {
                project_id: project.project_id,
                unit_id: unit.id,
                sold_on,
                price,
                reduce: unit.left.is_some() && self.reduce == "yes",
            }),
            _ => Err(errors.0),
        }
    }
}

/// What came of marking a lead as sold. Only Saved changed something.
pub enum Marked {
    Saved,
    /// First the person must say if one is taken from the units left.
    Ask(Box<LeadPage>, Question),
    Refused(Box<LeadPage>, Vec<String>),
    NoLead(Box<MissingPage>),
}

/// The rules for a sale, for the old form and the API.
pub async fn try_mark<M: WebModel>(
    app: &App<M>,
    login: Login,
    id: u32,
    form: &SaleForm,
) -> Result<Marked, StoreError> {
    let (store, user) = (login.store.clone(), login.user.id);
    let start = load(app, login, "leads").await?;
    let now = start.now;
    // The page is only made for a lead that this person can see.
    let page = match prepare_lead(start, id).await? {
        Ok(page) => page,
        Err(layout) => return Ok(Marked::NoLead(Box::new(MissingPage { layout }))),
    };
    let sold = || vec![ALREADY_SOLD.to_string()];
    let sale = match form.check(&page.sale.projects, now.date()) {
        Err(errors) => return Ok(Marked::Refused(page, errors)),
        Ok(_) if page.sale.current.is_some() || page.sale.elsewhere => {
            return Ok(Marked::Refused(page, sold()));
        }
        Ok(sale) => sale,
    };
    if let Some(question) = form.question(&page.sale.projects) {
        return Ok(Marked::Ask(page, question));
    }
    Ok(match store.local().mark_sold(id, &sale, user, now).await? {
        true => Marked::Saved,
        false => Marked::Refused(page, sold()),
    })
}

pub async fn mark<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<SaleForm>,
) -> Response {
    let login = match check_form(&app, &cookies, Role::Staff, &form.csrf).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    match try_mark(&app, login, id, &form).await {
        Ok(Marked::Saved) => back_to(id),
        Ok(Marked::Ask(mut template, question)) => {
            template.sale.question = Some(question);
            template.sale.form = form;
            page(StatusCode::OK, *template)
        }
        Ok(Marked::Refused(mut template, errors)) => {
            template.sale.errors = errors;
            template.sale.form = form;
            page(StatusCode::UNPROCESSABLE_ENTITY, *template)
        }
        Ok(Marked::NoLead(template)) => page(StatusCode::NOT_FOUND, *template),
        Err(error) => problem(&error),
    }
}

#[derive(Deserialize)]
pub struct UndoForm {
    csrf: String,
    /// So an old page can't undo a newer sale.
    #[serde(default)]
    sale: u32,
}

/// Undoes a sale that this person can see. Ok(false) if there is nothing to undo any more.
/// The inner Err is for a lead that they can't see.
pub async fn try_undo<M: WebModel>(
    app: &App<M>,
    login: Login,
    id: u32,
    sale: u32,
) -> Result<Result<bool, Box<MissingPage>>, StoreError> {
    let (store, user) = (login.store.clone(), login.user.id);
    let start = load(app, login, "leads").await?;
    let now = start.now;
    let page = match prepare_lead(start, id).await? {
        Ok(page) => page,
        Err(layout) => return Ok(Err(Box::new(MissingPage { layout }))),
    };
    if page.sale.current.is_none_or(|current| current.id != sale) {
        return Ok(Ok(false));
    }
    Ok(Ok(store.local().undo_sale(id, sale, user, now).await?))
}

pub async fn undo<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Form(form): Form<UndoForm>,
) -> Response {
    let login = match check_form(&app, &cookies, Role::Staff, &form.csrf).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    match try_undo(&app, login, id, form.sale).await {
        // If there was nothing to undo, the page shows how it is now.
        Ok(Ok(_)) => back_to(id),
        Ok(Err(template)) => page(StatusCode::NOT_FOUND, *template),
        Err(error) => problem(&error),
    }
}

fn back_to(lead: u32) -> Response {
    Redirect::to(&format!("/dashboard/leads/{lead}")).into_response()
}
