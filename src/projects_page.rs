//! The Projects pages of the dashboard: the list, one project and its details.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use serde::Deserialize;

use crate::cards::size_text;
use crate::dashboard::{
    Choice, Layout, LeadRow, MissingPage, Saved, Start, VisitRow, check_form, page, problem, start,
};
use crate::form::{self, Errors, FormData};
use crate::projects::{Availability, Project, ProjectType, Stage, Unit, same};
use crate::sales_page::SaleRow;
use crate::store::ProjectStore;
use crate::tools::{one_line, split_list};
use crate::users::Role;
use crate::web::{App, WebModel};

const NAME_USED: &str = "This name is already used. Please choose another one.";
const LATEST: usize = 10;
const HIDDEN: &str = "Hidden";
pub const FROM_CRM: &str = "Projects come from your CRM. Please change them there.";

fn or_dash(value: Option<String>) -> String {
    value.unwrap_or("–".to_string())
}

// The list

/// The filters are in the address, so a refresh keeps them.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Filters {
    kind: String,
    area: String,
    status: String,
    saved: bool,
}

impl Filters {
    fn active(&self) -> bool {
        [&self.kind, &self.area, &self.status]
            .iter()
            .any(|value| !value.is_empty())
    }

    fn matches(&self, project: &Project) -> bool {
        (self.kind.is_empty() || self.kind == project.kind.name())
            && (self.area.is_empty() || same(&self.area, &project.area))
            && match self.status.as_str() {
                "" => true,
                HIDDEN => !project.active,
                status => project.stage.is_some_and(|stage| stage.name() == status),
            }
    }
}

#[derive(Template)]
#[template(path = "projects.html")]
struct ProjectsPage {
    layout: Layout,
    /// True if the projects are copies from the CRM.
    from_crm: bool,
    /// Only owners can change projects, and never the copies from a CRM.
    can_edit: bool,
    /// This person only sees chosen projects.
    limited: bool,
    filters: Filters,
    kinds: [ProjectType; 10],
    areas: Vec<String>,
    stages: [Stage; 3],
    total: usize,
    rows: Vec<ProjectRow>,
}

struct ProjectRow {
    id: u32,
    name: String,
    badges: Vec<&'static str>,
    kind: &'static str,
    area: String,
    stage: &'static str,
    units: String,
    price: String,
    possession: String,
}

/// What a person must know about a project at first sight.
fn badges(project: &Project) -> Vec<&'static str> {
    let mut badges = vec![];
    if !project.active {
        badges.push(HIDDEN);
    } else if project.units.is_empty() {
        badges.push("No unit types yet");
    } else if !project.is_available() {
        badges.push("Nothing available");
    }
    if project.demo {
        badges.push("Demo data");
    }
    badges
}

fn place(project: &Project) -> String {
    match &project.city {
        Some(city) => format!("{}, {city}", project.area),
        None => project.area.clone(),
    }
}

fn possession(project: &Project) -> Option<String> {
    let date = project.possession_date;
    date.map(|date| date.format("%-d %b %Y").to_string())
}

impl From<&Project> for ProjectRow {
    fn from(project: &Project) -> Self {
        let labels: Vec<&str> = project.units.iter().map(|u| u.label.as_str()).collect();
        let cheapest = project.available().min_by_key(|unit| unit.price_from);
        Self {
            id: project.id,
            name: project.name.clone(),
            badges: badges(project),
            kind: project.kind.name(),
            area: place(project),
            stage: project.stage.map_or("–", |stage| stage.name()),
            units: match labels.is_empty() {
                true => "–".to_string(),
                false => labels.join("; "),
            },
            price: or_dash(cheapest.map(|unit| {
                let from = crate::cards::price_text(unit.price_from);
                format!("from {from}")
            })),
            possession: or_dash(possession(project)),
        }
    }
}

pub async fn list<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(filters): Query<Filters>,
) -> Response {
    let start = match start(&app, &cookies, Role::Staff, "projects").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let mut areas: Vec<String> = start.projects.iter().map(|p| p.area.clone()).collect();
    areas.sort_by_key(|area| area.to_lowercase());
    areas.dedup_by(|a, b| same(a, b));
    let rows = start.projects.iter().filter(|p| filters.matches(p));
    let template = ProjectsPage {
        from_crm: start.layout.connected,
        can_edit: start.layout.owner && !start.layout.connected,
        limited: start.is_limited(),
        kinds: ProjectType::ALL,
        areas,
        stages: Stage::ALL,
        total: start.projects.len(),
        rows: rows.map(ProjectRow::from).collect(),
        filters,
        layout: start.layout,
    };
    page(StatusCode::OK, template)
}

// One project

#[derive(Template)]
#[template(path = "project.html")]
struct ProjectPage {
    layout: Layout,
    can_edit: bool,
    saved: bool,
    id: u32,
    name: String,
    badges: Vec<&'static str>,
    /// Name and value of each detail.
    details: Vec<(&'static str, String)>,
    description: Option<String>,
    units: Vec<UnitRow>,
    leads: Vec<LeadRow>,
    total_leads: usize,
    visits: Vec<VisitRow>,
    sales: Vec<SaleRow>,
}

struct UnitRow {
    id: u32,
    label: String,
    status: Availability,
    size: String,
    price: String,
    left: String,
    features: Vec<String>,
}

impl From<&Unit> for UnitRow {
    fn from(unit: &Unit) -> Self {
        let features = unit.features.iter();
        Self {
            id: unit.id,
            label: unit.label.clone(),
            status: unit.status,
            size: or_dash(unit.size_sqft.map(size_text)),
            price: unit.price(),
            left: or_dash(unit.units_left.map(|count| count.to_string())),
            features: features
                .map(|f| format!("{}: {}", f.field.name, f.value))
                .collect(),
        }
    }
}

fn missing(layout: Layout) -> Box<Response> {
    Box::new(page(StatusCode::NOT_FOUND, MissingPage { layout }))
}

/// Everything for a page about one project. The Err is what to show if this person may not
/// see it: the same as for one that doesn't exist.
pub async fn open<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    role: Role,
    id: u32,
) -> Result<(Start, Project), Box<Response>> {
    let start = start(app, cookies, role, "projects").await?;
    match start.projects.iter().find(|project| project.id == id) {
        Some(project) => {
            let project = project.clone();
            Ok((start, project))
        }
        None => Err(missing(start.layout)),
    }
}

/// Like `open`, but only if an owner may change the project here.
pub async fn open_to_change<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    id: u32,
) -> Result<(Start, Project), Box<Response>> {
    let (start, project) = open(app, cookies, Role::Owner, id).await?;
    match start.layout.connected {
        true => Err(from_crm()),
        false => Ok((start, project)),
    }
}

pub fn from_crm() -> Box<Response> {
    Box::new((StatusCode::FORBIDDEN, FROM_CRM).into_response())
}

pub async fn show<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Query(query): Query<Saved>,
) -> Response {
    let (mut start, project) = match open(&app, &cookies, Role::Staff, id).await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let sales = match start.store.local().sales(None, Some(id)).await {
        Ok(sales) => sales,
        Err(error) => return problem(&error),
    };
    start.only_project(id);
    let (leads, visits) = (start.lead_rows(), start.visit_rows());
    let details = [
        ("Type", Some(project.kind.name().to_string())),
        ("Area", Some(place(&project))),
        ("Address", project.address.clone()),
        ("Status", project.stage.map(|s| s.name().to_string())),
        ("Possession", possession(&project)),
        ("RERA number", project.rera.clone()),
        (
            "Amenities",
            Some(project.amenities.join(", ")).filter(|text| !text.is_empty()),
        ),
    ];
    let template = ProjectPage {
        can_edit: start.layout.owner && !start.layout.connected,
        layout: start.layout,
        saved: query.saved,
        id,
        badges: badges(&project),
        details: details
            .into_iter()
            .map(|(name, value)| (name, value.unwrap_or("Not known".to_string())))
            .collect(),
        units: project.units.iter().map(UnitRow::from).collect(),
        name: project.name,
        description: project.description,
        total_leads: leads.len(),
        leads: leads.into_iter().take(LATEST).collect(),
        visits,
        sales: sales
            .into_iter()
            .filter(|sale| sale.undone_at.is_none())
            .map(SaleRow::from)
            .collect(),
    };
    page(StatusCode::OK, template)
}

// The details form

#[derive(Template)]
#[template(path = "project_form.html")]
struct FormPage {
    layout: Layout,
    /// None for a new project.
    id: Option<u32>,
    form: ProjectForm,
    kinds: [ProjectType; 10],
    stages: [Stage; 3],
    errors: Vec<String>,
}

/// The form as text, so a mistake can be shown again exactly as it was typed. A CSV file
/// is checked with it too.
#[derive(Clone, Default, PartialEq)]
pub struct ProjectForm {
    pub name: String,
    pub kind: String,
    pub area: String,
    pub city: String,
    pub address: String,
    pub stage: String,
    pub possession_date: String,
    pub rera: String,
    pub description: String,
    pub amenities: String,
    pub hidden: bool,
}

impl From<&Project> for ProjectForm {
    fn from(project: &Project) -> Self {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        let date = project.possession_date;
        Self {
            name: project.name.clone(),
            kind: project.kind.name().to_string(),
            area: project.area.clone(),
            city: text(&project.city),
            address: text(&project.address),
            stage: project.stage.map_or("", |stage| stage.name()).to_string(),
            possession_date: date.map(|date| date.to_string()).unwrap_or_default(),
            rera: text(&project.rera),
            description: text(&project.description),
            amenities: project.amenities.join(", "),
            hidden: !project.active,
        }
    }
}

impl From<&FormData> for ProjectForm {
    fn from(data: &FormData) -> Self {
        let line = |name| one_line(&data.get(name));
        Self {
            name: line("name"),
            kind: data.get("kind"),
            area: line("area"),
            city: line("city"),
            address: line("address"),
            stage: data.get("stage"),
            possession_date: data.get("possession_date"),
            rera: line("rera"),
            description: data.get("description"),
            amenities: line("amenities"),
            hidden: data.get("active") == "no",
        }
    }
}

impl ProjectForm {
    /// Returns the project without unit types, or everything that is wrong.
    pub fn check(&self) -> Result<Project, Vec<String>> {
        let mut errors = Errors::default();
        errors.check(!self.name.is_empty(), "Project name is needed.");
        errors.check(!self.area.is_empty(), "Area is needed.");
        for (label, text, max) in [
            ("Project name", &self.name, 80),
            ("Area", &self.area, 80),
            ("City", &self.city, 80),
            ("Address", &self.address, 200),
            ("RERA number", &self.rera, 60),
            ("Description", &self.description, 1000),
            ("Amenities", &self.amenities, 500),
        ] {
            errors.short(label, text, max);
        }
        let kinds = ProjectType::ALL.map(|kind| kind.name()).join(", ");
        let kind = errors.need(
            ProjectType::from_name(&self.kind),
            format!("Choose a project type: {kinds}."),
        );
        let stage = match self.stage.as_str() {
            "" => None,
            text => errors.need(
                Stage::from_name(text),
                "Project status must be Upcoming, Under construction or Ready, or empty.",
            ),
        };
        let possession_date = match self.possession_date.as_str() {
            "" => None,
            text => errors.need(form::date(text), "Possession date is not a real date."),
        };
        let optional = |text: &String| (!text.is_empty()).then(|| text.clone());
        match kind {
            Some(kind) if errors.0.is_empty() => Ok(Project {
                kind,
                area: self.area.clone(),
                city: optional(&self.city),
                address: optional(&self.address),
                stage,
                possession_date,
                rera: optional(&self.rera),
                description: optional(&self.description),
                amenities: split_list(&self.amenities),
                active: !self.hidden,
                ..Project::new(&self.name)
            }),
            _ => Err(errors.0),
        }
    }
}

fn form_page(layout: Layout, id: Option<u32>, form: ProjectForm, errors: Vec<String>) -> Response {
    let status = match errors.is_empty() {
        true => StatusCode::OK,
        false => StatusCode::UNPROCESSABLE_ENTITY,
    };
    let template = FormPage {
        layout,
        id,
        form,
        kinds: ProjectType::ALL,
        stages: Stage::ALL,
        errors,
    };
    page(status, template)
}

pub async fn new<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    match start(&app, &cookies, Role::Owner, "projects").await {
        Ok(start) if start.layout.connected => *from_crm(),
        Ok(start) => form_page(start.layout, None, ProjectForm::default(), vec![]),
        Err(response) => *response,
    }
}

pub async fn edit<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
) -> Response {
    match open_to_change(&app, &cookies, id).await {
        Ok((start, project)) => {
            form_page(start.layout, Some(id), ProjectForm::from(&project), vec![])
        }
        Err(response) => *response,
    }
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
    let start = match start(app, cookies, Role::Owner, "projects").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    if start.layout.connected {
        return *from_crm();
    }
    if id.is_some() && !start.projects.iter().any(|p| Some(p.id) == id) {
        return *missing(start.layout);
    }
    let form = ProjectForm::from(&data);
    // The database only notices exactly the same name, so check letter case here.
    let used = |project: &Project| {
        let mut others = start.projects.iter().filter(|other| Some(other.id) != id);
        others.any(|other| same(&other.name, &project.name))
    };
    let errors = match form.check() {
        Ok(project) if used(&project) => vec![NAME_USED.to_string()],
        Ok(project) => match start.store.save_project(id, &project).await {
            Ok(Some(id)) => return back_to(id),
            Ok(None) => vec![NAME_USED.to_string()],
            Err(error) => return problem(&error),
        },
        Err(errors) => errors,
    };
    form_page(start.layout, id, form, errors)
}

pub fn back_to(project_id: u32) -> Response {
    Redirect::to(&format!("/dashboard/projects/{project_id}?saved=true")).into_response()
}

/// The projects to choose from in a filter.
pub fn choices(projects: &[Project], selected: Option<u32>) -> Vec<Choice> {
    projects
        .iter()
        .map(|project| Choice {
            id: project.id,
            name: project.name.clone(),
            selected: Some(project.id) == selected,
        })
        .collect()
}
