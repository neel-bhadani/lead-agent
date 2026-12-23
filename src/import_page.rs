//! Adding many projects from a CSV file: first a preview, and only after the owner says yes
//! everything is saved. Nothing is kept on the server in between.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use serde::Deserialize;

use crate::dashboard::{Layout, Start, check_form, page, problem, start};
use crate::import::{MAX_ROWS, read, sample as sample_file};
use crate::projects::Project;
use crate::projects_page::from_crm;
use crate::store::LeadStore;
use crate::token;
use crate::users::Role;
use crate::web::{App, WebModel};

#[derive(Template)]
#[template(path = "import.html")]
struct ImportPage {
    layout: Layout,
    max_rows: usize,
    csv: String,
    errors: Vec<String>,
    preview: Option<Preview>,
}

struct Preview {
    rows: Vec<Row>,
    projects: usize,
    units: usize,
    /// Stands for exactly what is shown. If it would be different when the owner says yes,
    /// they see the new preview first.
    plan: String,
}

struct Row {
    project: String,
    /// The project exists already.
    there: bool,
    place: String,
    kind: &'static str,
    unit: String,
    status: &'static str,
    price: String,
    left: String,
}

impl Preview {
    fn new(projects: &[Project]) -> Self {
        let rows = projects.iter().flat_map(|project| {
            project.units.iter().map(|unit| Row {
                project: project.name.clone(),
                there: project.id > 0,
                place: project.area.clone(),
                kind: project.kind.name(),
                unit: unit.label.clone(),
                status: unit.status.name(),
                price: unit.price(),
                left: unit.units_left.map_or("–".to_string(), |n| n.to_string()),
            })
        });
        let rows: Vec<Row> = rows.collect();
        Self {
            projects: projects.iter().filter(|project| project.id == 0).count(),
            units: rows.len(),
            rows,
            plan: plan_of(projects),
        }
    }
}

fn plan_of(projects: &[Project]) -> String {
    token::hash(&format!("{projects:?}"))
}

async fn open<M: WebModel>(app: &App<M>, cookies: &CookieJar) -> Result<Start, Box<Response>> {
    let start = start(app, cookies, Role::Owner, "projects").await?;
    match start.layout.connected {
        true => Err(from_crm()),
        false => Ok(start),
    }
}

fn import_page(
    layout: Layout,
    csv: String,
    errors: Vec<String>,
    preview: Option<Preview>,
) -> Response {
    let status = match errors.is_empty() {
        true => StatusCode::OK,
        false => StatusCode::UNPROCESSABLE_ENTITY,
    };
    let template = ImportPage {
        layout,
        max_rows: MAX_ROWS,
        csv,
        errors,
        preview,
    };
    page(status, template)
}

pub async fn show<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    match open(&app, &cookies).await {
        Ok(start) => import_page(start.layout, String::new(), vec![], None),
        Err(response) => *response,
    }
}

pub async fn sample<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    let start = match open(&app, &cookies).await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    match start.store.custom_fields().await {
        Ok(fields) => {
            let headers = [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"projects-sample.csv\"",
                ),
            ];
            (headers, sample_file(&fields)).into_response()
        }
        Err(error) => problem(&error),
    }
}

#[derive(Deserialize)]
pub struct ImportForm {
    csrf: String,
    #[serde(default)]
    csv: String,
    #[serde(default)]
    plan: String,
}

pub async fn preview<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(form): Form<ImportForm>,
) -> Response {
    run(&app, &cookies, form, false).await
}

pub async fn save<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Form(form): Form<ImportForm>,
) -> Response {
    run(&app, &cookies, form, true).await
}

/// The file is always read and checked from the start, also when it is saved.
async fn run<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    form: ImportForm,
    confirmed: bool,
) -> Response {
    if let Err(response) = check_form(app, cookies, Role::Owner, &form.csrf).await {
        return *response;
    }
    let start = match open(app, cookies).await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let fields = match start.store.custom_fields().await {
        Ok(fields) => fields,
        Err(error) => return problem(&error),
    };
    let projects = match read(&form.csv, &start.projects, &fields) {
        Ok(projects) => projects,
        Err(errors) => return import_page(start.layout, form.csv, errors, None),
    };
    if confirmed && form.plan == plan_of(&projects) {
        return match start.store.import_projects(&projects).await {
            Ok(true) => Redirect::to("/dashboard/projects?saved=true").into_response(),
            Ok(false) => {
                let error = "A project name was used meanwhile. Please check the preview again.";
                import_page(start.layout, form.csv, vec![error.to_string()], None)
            }
            Err(error) => problem(&error),
        };
    }
    let preview = Preview::new(&projects);
    import_page(start.layout, form.csv, vec![], Some(preview))
}
