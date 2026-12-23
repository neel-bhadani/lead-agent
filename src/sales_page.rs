//! The Sold form on a lead's page. Only a logged-in person can use it. There is no AI
//! tool for it, and it changes nothing in a CRM or on the property.

use std::sync::Arc;

use axum::extract::{Form, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::NaiveDate;
use serde::Deserialize;

use crate::cards::price_text;
use crate::dashboard::{check_form, page, prepare_lead, problem};
use crate::form;
use crate::money::parse_lakh;
use crate::projects::Project;
use crate::sqlite::{NewSale, Sale};
use crate::store::Lead;
use crate::users::Role;
use crate::web::{App, WebModel};

/// What the lead page shows about the sale.
pub struct SalePanel {
    pub current: Option<SaleRow>,
    /// Sales that were undone, as a record.
    pub undone: Vec<SaleRow>,
    pub projects: Vec<(u32, String)>,
    pub form: SaleForm,
    pub today: String,
    pub errors: Vec<String>,
}

pub struct SaleRow {
    pub id: u32,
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
            text: format!(
                "{} on {}{}",
                sale.project_name,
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
    pub fn new(lead: &Lead, projects: &[Project], sales: Vec<Sale>, today: NaiveDate) -> Self {
        let mut choices: Vec<(u32, String)> =
            projects.iter().map(|p| (p.id, p.name.clone())).collect();
        // A property from the other mode that this buyer visited can be sold too.
        for visit in &lead.visits {
            if !choices.iter().any(|(id, _)| *id == visit.project_id) {
                choices.push((visit.project_id, visit.project_name.clone()));
            }
        }
        let (undone, current): (Vec<_>, Vec<_>) =
            sales.into_iter().partition(|sale| sale.undone_at.is_some());
        Self {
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
    pub project: String,
    pub sold_on: String,
    pub price_lakh: String,
}

impl SaleForm {
    fn check(&self, projects: &[(u32, String)], today: NaiveDate) -> Result<NewSale, Vec<String>> {
        let mut errors = form::Errors::default();
        let project = projects
            .iter()
            .find(|(id, _)| id.to_string() == self.project);
        let project = errors.need(project, "Choose the property that was sold.");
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
        match (project, date) {
            (Some((project_id, _)), Some(sold_on)) if errors.0.is_empty() => Ok(NewSale {
                project_id: *project_id,
                sold_on,
                price,
            }),
            _ => Err(errors.0),
        }
    }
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
    // The page is only made for a lead of this builder.
    let mut template = match prepare_lead(&app, &cookies, id).await {
        Ok(template) => template,
        Err(response) => return *response,
    };
    let now = (app.clock)();
    let errors = match form.check(&template.sale.projects, now.date()) {
        Err(errors) => errors,
        Ok(sale) => {
            let store = login.store.local();
            match store.mark_sold(id, &sale, login.user.id, now).await {
                Ok(true) => return back_to(id),
                Ok(false) => vec!["This lead is already marked as sold.".to_string()],
                Err(error) => return problem(&error),
            }
        }
    };
    template.sale.errors = errors;
    template.sale.form = form;
    page(StatusCode::UNPROCESSABLE_ENTITY, template)
}

#[derive(Deserialize)]
pub struct UndoForm {
    csrf: String,
    /// So an old page can't undo a newer sale.
    #[serde(default)]
    sale: u32,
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
    let store = login.store.local();
    let undone = store.undo_sale(id, form.sale, login.user.id, (app.clock)());
    match undone.await {
        // Nothing to undo: the page then shows how it is now.
        Ok(_) => back_to(id),
        Err(error) => problem(&error),
    }
}

fn back_to(lead: u32) -> Response {
    Redirect::to(&format!("/dashboard/leads/{lead}")).into_response()
}
