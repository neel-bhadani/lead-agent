//! The Campaigns pages: the report, the links with their QR codes, and the CSV file.
//! Staff see everything except money. Only owners can add or change a campaign.

use std::sync::Arc;

use askama::Template;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::NaiveDate;
use serde::Deserialize;

use crate::campaigns::{
    Campaign, Numbers, Period, Report, ReportRow, Source, parse_spend, qr_code, rupees,
};
use crate::dashboard::{
    Choice, Layout, MissingPage, Saved, Start, check_form, page, problem, start,
};
use crate::form::{self, Errors, FormData};
use crate::projects::Project;
use crate::projects_page;
use crate::store::StoreError;
use crate::token::short_code;
use crate::tools::one_line;
use crate::users::{Access, Role};
use crate::web::{App, WebModel};

const NOT_KNOWN: &str = "-";

/// The dates and the project. They are in the address, so a refresh and the CSV file keep it.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Dates {
    from: String,
    to: String,
    project: String,
}

impl Dates {
    fn period(&self) -> Result<Period, &'static str> {
        let read = |text: &str| match text.trim() {
            "" => Ok(None),
            text => form::date(text)
                .map(Some)
                .ok_or("Please choose a real date."),
        };
        let (from, to) = (read(&self.from)?, read(&self.to)?);
        if from.zip(to).is_some_and(|(from, to)| from > to) {
            return Err("The first date must be before the second one.");
        }
        Ok(Period { from, to })
    }
}

#[derive(Template)]
#[template(path = "campaigns.html")]
struct CampaignsPage {
    layout: Layout,
    dates: Dates,
    projects: Vec<Choice>,
    error: &'static str,
    filtered: bool,
    any: bool,
    rows: Vec<Row>,
    total: Numbers,
    /// Empty for staff: it never gets into their page.
    total_spend: String,
}

struct Row {
    /// None for Direct.
    campaign: Option<CampaignRow>,
    numbers: Numbers,
    /// Spend, then the cost per lead, visit and sale. None for staff.
    money: Option<[String; 4]>,
}

struct CampaignRow {
    id: u32,
    name: String,
    source: &'static str,
    state: &'static str,
    dates: String,
    demo: bool,
}

fn dates_text(campaign: &Campaign) -> String {
    let text = |date: NaiveDate| date.format("%-d %b %Y").to_string();
    match campaign.ends_on {
        Some(end) => format!("{} to {}", text(campaign.starts_on), text(end)),
        None => format!("From {}", text(campaign.starts_on)),
    }
}

fn row(row: ReportRow, today: NaiveDate, owner: bool) -> Row {
    let costs = row.costs;
    let money = [costs.spend, costs.per_lead, costs.per_visit, costs.per_sale];
    Row {
        campaign: row.campaign.map(|campaign| CampaignRow {
            dates: dates_text(&campaign),
            id: campaign.id,
            source: campaign.source.name(),
            state: campaign.state(today),
            demo: campaign.demo,
            name: campaign.name,
        }),
        numbers: row.numbers,
        money: owner.then(|| money.map(money_text)),
    }
}

fn money_text(amount: Option<u64>) -> String {
    amount.map_or(NOT_KNOWN.to_string(), rupees)
}

/// The report of the campaigns that this person may see, or only of one project.
async fn report(start: &Start, dates: &Dates, period: Period) -> Result<Report, StoreError> {
    let store = start.store.local();
    let chosen = chosen_project(start, dates);
    let only: Option<Vec<u32>> = match (chosen, &start.access) {
        (Some(id), _) => Some(vec![id]),
        (None, Access::Only(ids)) => Some(ids.iter().copied().collect()),
        (None, Access::All) => None,
    };
    let counted = store.campaign_numbers(period, only.as_deref()).await?;
    let mut campaigns = store.campaigns().await?;
    if let Some(only) = &only {
        campaigns.retain_mut(|campaign| {
            if campaign.project_id.is_some_and(|id| only.contains(&id)) {
                return true;
            }
            // Its buyers asked about this project too. The ad spend was not for it.
            campaign.spend = None;
            !start.is_limited() && counted.iter().any(|(id, _)| *id == Some(campaign.id))
        });
    }
    let today = start.now.date();
    Ok(Report::new(campaigns, &counted, period, today))
}

fn chosen_project(start: &Start, dates: &Dates) -> Option<u32> {
    let mut ids = start.projects.iter().map(|project| project.id);
    ids.find(|id| id.to_string() == dates.project)
}

pub async fn list<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(dates): Query<Dates>,
) -> Response {
    let start = match start(&app, &cookies, Role::Staff, "campaigns").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let (period, error) = match dates.period() {
        Ok(period) => (period, ""),
        Err(error) => (Period::default(), error),
    };
    let today = start.now.date();
    let report = match report(&start, &dates, period).await {
        Ok(report) => report,
        Err(error) => return problem(&error),
    };
    let owner = start.layout.owner;
    let chosen = chosen_project(&start, &dates);
    let projects = projects_page::choices(&start.projects, chosen);
    let template = CampaignsPage {
        layout: start.layout,
        dates,
        error,
        filtered: period != Period::default() || chosen.is_some(),
        projects,
        any: report.rows.len() > 1,
        total: report.total,
        total_spend: match owner {
            true => money_text(report.total_spend),
            false => String::new(),
        },
        rows: report
            .rows
            .into_iter()
            .map(|r| row(r, today, owner))
            .collect(),
    };
    page(StatusCode::OK, template)
}

pub async fn csv<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Query(dates): Query<Dates>,
) -> Response {
    let start = match start(&app, &cookies, Role::Staff, "campaigns").await {
        Ok(start) => start,
        Err(response) => return *response,
    };
    let period = match dates.period() {
        Ok(period) => period,
        Err(error) => return (StatusCode::BAD_REQUEST, error).into_response(),
    };
    let today = start.now.date();
    match report(&start, &dates, period).await {
        Ok(report) => {
            let headers = [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"campaigns.csv\"",
                ),
            ];
            (headers, report.csv(today, start.layout.owner)).into_response()
        }
        Err(error) => problem(&error),
    }
}

/// The form as text, so a mistake can be shown again exactly as it was typed.
#[derive(Default)]
struct CampaignForm {
    name: String,
    source: String,
    starts_on: String,
    ends_on: String,
    project: String,
    active: bool,
    spend: String,
}

impl CampaignForm {
    fn of(campaign: &Campaign) -> Self {
        Self {
            name: campaign.name.clone(),
            source: campaign.source.name().to_string(),
            starts_on: campaign.starts_on.to_string(),
            ends_on: campaign.ends_on.map(|d| d.to_string()).unwrap_or_default(),
            project: campaign
                .project_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            active: campaign.active,
            spend: campaign.spend.map(|n| n.to_string()).unwrap_or_default(),
        }
    }

    fn from_data(data: &FormData) -> Self {
        Self {
            name: one_line(&data.get("name")),
            source: data.get("source"),
            starts_on: data.get("starts_on"),
            ends_on: data.get("ends_on"),
            project: data.get("project"),
            active: data.get("active") == "yes",
            spend: data.get("spend"),
        }
    }

    /// Returns the campaign without its id and code, or everything that is wrong.
    /// `choices` are the only projects that can be chosen.
    fn check(&self, choices: &[(u32, String)]) -> Result<Campaign, Vec<String>> {
        let mut errors = Errors::default();
        errors.check(!self.name.is_empty(), "Name is needed.");
        errors.short("Name", &self.name, 80);
        let source = errors.need(Source::from_name(&self.source), "Choose a source.");
        let starts_on = errors.need(form::date(&self.starts_on), "Choose the start date.");
        let ends_on = match self.ends_on.as_str() {
            "" => None,
            text => errors.need(form::date(text), "End date is not a real date."),
        };
        errors.check(
            starts_on
                .zip(ends_on)
                .is_none_or(|(start, end)| start <= end),
            "End date must be on or after the start date.",
        );
        let project = match self.project.as_str() {
            "" => None,
            text => {
                let found = choices.iter().find(|(id, _)| id.to_string() == text);
                errors.need(found, "Choose a project from the list.")
            }
        };
        let spend = parse_spend(&self.spend).unwrap_or_else(|()| {
            let message = "Ad spend must be whole rupees, such as 25000.";
            errors.check(false, message);
            None
        });
        match (source, starts_on) {
            (Some(source), Some(starts_on)) if errors.0.is_empty() => Ok(Campaign {
                id: 0,
                code: String::new(),
                name: self.name.clone(),
                source,
                starts_on,
                ends_on,
                project_id: project.map(|(id, _)| *id),
                project_name: None,
                active: self.active,
                spend,
                demo: false,
            }),
            _ => Err(errors.0),
        }
    }
}

#[derive(Template)]
#[template(path = "campaign.html")]
struct CampaignPage {
    layout: Layout,
    /// None for a new campaign.
    campaign: Option<Shown>,
    form: CampaignForm,
    sources: [Source; 7],
    projects: Vec<(u32, String)>,
    errors: Vec<String>,
    saved: bool,
}

struct Shown {
    id: u32,
    name: String,
    source: &'static str,
    state: &'static str,
    dates: String,
    project: Option<String>,
    /// If the buyer sees the project's card now.
    card_shown: bool,
    link: String,
    /// The link works only on this computer.
    local_link: bool,
    demo: bool,
}

fn link_of(public_url: &str, slug: &str, code: &str) -> String {
    format!("{public_url}/c/{slug}?ad={code}")
}

/// What can be chosen in the form: the projects of today's mode, and the one that is
/// saved already, if that is from the other mode.
fn choices(projects: &[Project], campaign: Option<&Campaign>) -> Vec<(u32, String)> {
    let mut choices: Vec<(u32, String)> = projects
        .iter()
        .map(|project| {
            let status = match (project.active, project.is_available()) {
                (false, _) => " (Hidden)",
                (true, false) => " (nothing available)",
                (true, true) => "",
            };
            (project.id, format!("{}{status}", project.name))
        })
        .collect();
    let saved = campaign.and_then(|c| c.project_id.zip(c.project_name.clone()));
    if let Some((id, name)) = saved
        && !choices.iter().any(|(other, _)| *other == id)
    {
        choices.push((id, format!("{name} (not in your current list)")));
    }
    choices
}

/// The page of one campaign, or of a new one if `id` is None.
async fn prepare<M: WebModel>(
    app: &App<M>,
    cookies: &CookieJar,
    role: Role,
    id: Option<u32>,
) -> Result<(CampaignPage, Option<Campaign>), Box<Response>> {
    let start = start(app, cookies, role, "campaigns").await?;
    let failed = |error| Box::new(problem(&error));
    let projects = &start.projects;
    let campaigns = start.store.local().campaigns().await.map_err(failed)?;
    let may_see = |campaign: &Campaign| match campaign.project_id {
        Some(project_id) => start.access.allows(project_id),
        None => !start.is_limited(),
    };
    let mut campaigns = campaigns.into_iter();
    let campaign = campaigns.find(|c| Some(c.id) == id && may_see(c));
    if id.is_some() && campaign.is_none() {
        let layout = start.layout;
        let missing = page(StatusCode::NOT_FOUND, MissingPage { layout });
        return Err(Box::new(missing));
    }
    let today = start.now.date();
    let mut form = CampaignForm {
        starts_on: today.to_string(),
        active: true,
        ..CampaignForm::default()
    };
    if let Some(campaign) = &campaign {
        form = CampaignForm::of(campaign);
    }
    if !start.layout.owner {
        form.spend = String::new(); // staff never see it
    }
    let template = CampaignPage {
        campaign: campaign.as_ref().map(|c| Shown {
            id: c.id,
            name: c.name.clone(),
            source: c.source.name(),
            state: c.state(today),
            dates: dates_text(c),
            project: c.project_name.clone(),
            card_shown: projects
                .iter()
                .any(|p| Some(p.id) == c.project_id && p.is_available()),
            link: link_of(&app.public_url, &start.layout.slug, &c.code),
            local_link: app.public_url.starts_with("http://"),
            demo: c.demo,
        }),
        projects: choices(projects, campaign.as_ref()),
        layout: start.layout,
        form,
        sources: Source::ALL,
        errors: vec![],
        saved: false,
    };
    Ok((template, campaign))
}

pub async fn new<M: WebModel>(State(app): State<Arc<App<M>>>, cookies: CookieJar) -> Response {
    match prepare(&app, &cookies, Role::Owner, None).await {
        Ok((template, _)) => page(StatusCode::OK, template),
        Err(response) => *response,
    }
}

pub async fn show<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
    Query(query): Query<Saved>,
) -> Response {
    match prepare(&app, &cookies, Role::Staff, Some(id)).await {
        Ok((mut template, _)) => {
            template.saved = query.saved;
            page(StatusCode::OK, template)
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
    let login = match check_form(app, cookies, Role::Owner, &data.get("csrf")).await {
        Ok(login) => login,
        Err(response) => return *response,
    };
    let (mut template, _) = match prepare(app, cookies, Role::Owner, id).await {
        Ok(prepared) => prepared,
        Err(response) => return *response,
    };
    let form = CampaignForm::from_data(&data);
    let mut campaign = match form.check(&template.projects) {
        Ok(campaign) => campaign,
        Err(errors) => {
            template.errors = errors;
            template.form = form;
            return page(StatusCode::UNPROCESSABLE_ENTITY, template);
        }
    };
    let store = login.store.local();
    let saved = match id {
        Some(id) => {
            campaign.id = id;
            store.save_campaign(&campaign).await.map(|_| id)
        }
        None => {
            campaign.code = short_code();
            store.add_campaign(&campaign).await
        }
    };
    match saved {
        Ok(id) => Redirect::to(&format!("/dashboard/campaigns/{id}?saved=true")).into_response(),
        Err(error) => problem(&error),
    }
}

/// The QR code of the campaign's link, for the page and to download.
pub async fn qr<M: WebModel>(
    State(app): State<Arc<App<M>>>,
    cookies: CookieJar,
    Path(id): Path<u32>,
) -> Response {
    let template = match prepare(&app, &cookies, Role::Staff, Some(id)).await {
        Ok((template, _)) => template,
        Err(response) => return *response,
    };
    let picture = template.campaign.and_then(|c| qr_code(&c.link));
    let Some(picture) = picture else {
        return problem(&StoreError("a QR code could not be made".to_string()));
    };
    let mut headers = HeaderMap::new();
    let kind = HeaderValue::from_static("image/svg+xml");
    headers.insert(header::CONTENT_TYPE, kind);
    (headers, picture).into_response()
}
