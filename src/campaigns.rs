//! Ad campaigns: their types, the numbers in the report and the CSV file.

use chrono::NaiveDate;

use crate::cards::with_commas;

/// Where an ad was shown. Buyers and the AI never see it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Facebook,
    Instagram,
    Google,
    WhatsApp,
    Hoarding,
    Broker,
    Other,
}

impl Source {
    pub const ALL: [Self; 7] = [
        Self::Facebook,
        Self::Instagram,
        Self::Google,
        Self::WhatsApp,
        Self::Hoarding,
        Self::Broker,
        Self::Other,
    ];

    /// Used in the form, the database and on the pages.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Facebook => "Facebook",
            Self::Instagram => "Instagram",
            Self::Google => "Google",
            Self::WhatsApp => "WhatsApp",
            Self::Hoarding => "Hoarding",
            Self::Broker => "Broker",
            Self::Other => "Other",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.name() == name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Campaign {
    pub id: u32,
    /// The random part of the link.
    pub code: String,
    pub name: String,
    pub source: Source,
    pub starts_on: NaiveDate,
    pub ends_on: Option<NaiveDate>,
    pub project_id: Option<u32>,
    pub project_name: Option<String>,
    pub active: bool,
    pub spend: Option<u64>,
    pub demo: bool,
}

impl Campaign {
    pub fn state(&self, today: NaiveDate) -> &'static str {
        if !self.active {
            "Stopped"
        } else if today < self.starts_on {
            "Not started"
        } else if self.ends_on.is_some_and(|end| today > end) {
            "Ended"
        } else {
            "Running"
        }
    }

    /// Only then its link does more than the normal chat link.
    pub fn is_running(&self, today: NaiveDate) -> bool {
        self.state(today) == "Running"
    }
}

/// Which leads the report counts: those who first came between these days.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Period {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}

impl Period {
    /// If the whole campaign is inside. Otherwise its total ad spend would be divided by
    /// only a part of its leads.
    fn covers(&self, campaign: &Campaign, today: NaiveDate) -> bool {
        self.from.is_none_or(|from| from <= campaign.starts_on)
            && self
                .to
                .is_none_or(|to| to >= campaign.ends_on.unwrap_or(today).min(today))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, sqlx::FromRow)]
pub struct Numbers {
    /// Leads who sent at least one message.
    pub chats: u32,
    /// Leads with a phone number.
    pub phones: u32,
    pub visits: u32,
    pub sales: u32,
}

impl Numbers {
    fn add(self, other: Self) -> Self {
        Self {
            chats: self.chats + other.chats,
            phones: self.phones + other.phones,
            visits: self.visits + other.visits,
            sales: self.sales + other.sales,
        }
    }
}

/// Ad spend and what it brought. None is shown as "-".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Costs {
    pub spend: Option<u64>,
    pub per_lead: Option<u64>,
    pub per_visit: Option<u64>,
    pub per_sale: Option<u64>,
}

/// Rounded to a whole rupee. None instead of dividing by zero.
fn each(spend: Option<u64>, count: u32) -> Option<u64> {
    let count = u64::from(count);
    (count > 0).then(|| spend.map(|spend| (spend + count / 2) / count))?
}

pub struct ReportRow {
    /// None for "Direct".
    pub campaign: Option<Campaign>,
    pub numbers: Numbers,
    pub costs: Costs,
}

pub struct Report {
    /// The newest campaign first, and Direct at the end.
    pub rows: Vec<ReportRow>,
    pub total: Numbers,
    pub total_spend: Option<u64>,
}

impl Report {
    /// `counted` has the numbers for each campaign, and for None those of Direct.
    pub fn new(
        campaigns: Vec<Campaign>,
        counted: &[(Option<u32>, Numbers)],
        period: Period,
        today: NaiveDate,
    ) -> Self {
        let numbers_of = |id: Option<u32>| {
            let found = counted.iter().find(|(campaign, _)| *campaign == id);
            found.map(|(_, numbers)| *numbers).unwrap_or_default()
        };
        let mut rows: Vec<ReportRow> = campaigns
            .into_iter()
            .map(|campaign| {
                let numbers = numbers_of(Some(campaign.id));
                let spend = campaign.spend;
                let part = spend.filter(|_| period.covers(&campaign, today));
                ReportRow {
                    numbers,
                    costs: Costs {
                        spend,
                        per_lead: each(part, numbers.phones),
                        per_visit: each(part, numbers.visits),
                        per_sale: each(part, numbers.sales),
                    },
                    campaign: Some(campaign),
                }
            })
            .collect();
        rows.push(ReportRow {
            campaign: None,
            numbers: numbers_of(None),
            costs: Costs::default(),
        });
        Self {
            total: rows
                .iter()
                .fold(Numbers::default(), |sum, row| sum.add(row.numbers)),
            total_spend: rows
                .iter()
                .filter_map(|row| row.costs.spend)
                .reduce(|a, b| a + b),
            rows,
        }
    }

    /// The report as a file for Excel or Google Sheets. Without `with_spend` it has no
    /// money in it at all.
    pub fn csv(&self, today: NaiveDate, with_spend: bool) -> String {
        let mut lines = vec![];
        let mut line = |cells: Vec<String>, money: [String; 4]| {
            let money = money.into_iter().filter(|_| with_spend);
            let cells: Vec<String> = cells
                .into_iter()
                .chain(money)
                .map(|c| csv_cell(&c))
                .collect();
            lines.push(cells.join(","));
        };
        let heads = [
            "Campaign",
            "Source",
            "Status",
            "Start",
            "End",
            "Project",
            "Demo data",
            "Chats started",
            "Leads with a phone number",
            "Visits booked",
            "Sales",
        ];
        line(
            heads.map(String::from).to_vec(),
            [
                "Ad spend (rupees)",
                "Cost per lead",
                "Cost per visit",
                "Cost per sale",
            ]
            .map(String::from),
        );
        let date = |date: Option<NaiveDate>| date.map(|d| d.to_string()).unwrap_or_default();
        let money = |amount: Option<u64>| amount.map(|a| a.to_string()).unwrap_or_default();
        let counts = |n: Numbers| [n.chats, n.phones, n.visits, n.sales].map(|n| n.to_string());
        for row in &self.rows {
            let mut cells = match &row.campaign {
                Some(c) => vec![
                    c.name.clone(),
                    c.source.name().to_string(),
                    c.state(today).to_string(),
                    c.starts_on.to_string(),
                    date(c.ends_on),
                    c.project_name.clone().unwrap_or_default(),
                    if c.demo { "yes" } else { "" }.to_string(),
                ],
                None => empty_after("Direct"),
            };
            cells.extend(counts(row.numbers));
            let c = row.costs;
            line(
                cells,
                [c.spend, c.per_lead, c.per_visit, c.per_sale].map(money),
            );
        }
        let mut cells = empty_after("Total");
        cells.extend(counts(self.total));
        line(cells, [self.total_spend, None, None, None].map(money));
        // The mark at the start tells Excel that the letters may be Hindi.
        format!("\u{feff}{}\r\n", lines.join("\r\n"))
    }
}

fn empty_after(name: &str) -> Vec<String> {
    let mut cells = vec![String::new(); 7];
    cells[0] = name.to_string();
    cells
}

/// One cell, in quotes. A spreadsheet runs a cell that starts with = + - or @ as a
/// formula, so those get a ' in front, which makes them plain text.
pub fn csv_cell(text: &str) -> String {
    let first = text.trim_start().chars().next();
    let formula =
        first.is_some_and(|c| "=+-@＝＋－＠|%".contains(c)) || text.starts_with(['\t', '\r', '\n']);
    let mark = if formula { "'" } else { "" };
    format!("\"{mark}{}\"", text.replace('"', "\"\""))
}

/// "₹1,25,000". For ad spend, where every rupee is shown.
pub fn rupees(amount: u64) -> String {
    format!("₹{}", with_commas(amount))
}

/// "25000", "₹25,000" or "" for not known. The Err means that it is not an amount.
pub fn parse_spend(text: &str) -> Result<Option<u64>, ()> {
    let digits: String = text
        .trim()
        .trim_start_matches('₹')
        .chars()
        .filter(|c| *c != ',' && *c != ' ')
        .collect();
    if digits.is_empty() {
        return Ok(None);
    }
    // At most 100 crore.
    match digits.parse() {
        Ok(amount) if amount <= 1_000_000_000 => Ok(Some(amount)),
        _ => Err(()),
    }
}

/// The QR code of a link as a picture. Made here, so no other website sees the link.
pub fn qr_code(link: &str) -> Option<String> {
    let code = qrcode::QrCode::new(link).ok()?;
    let picture = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(300, 300)
        .build();
    Some(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn campaign() -> Campaign {
        Campaign {
            id: 1,
            code: "abc".to_string(),
            name: "=HYPERLINK(\"x\")".to_string(),
            source: Source::Facebook,
            starts_on: day("2026-12-01"),
            ends_on: Some(day("2026-12-20")),
            project_id: None,
            project_name: None,
            active: true,
            spend: Some(1000),
            demo: false,
        }
    }

    #[test]
    fn a_campaign_runs_only_between_its_dates() {
        let mut campaign = campaign();
        for (today, state) in [
            ("2026-11-30", "Not started"),
            ("2026-12-01", "Running"),
            ("2026-12-20", "Running"),
            ("2026-12-21", "Ended"),
        ] {
            assert_eq!(campaign.state(day(today)), state);
        }
        campaign.ends_on = None;
        assert!(campaign.is_running(day("2030-01-01")));
        campaign.active = false;
        assert!(!campaign.is_running(day("2026-12-02")));
    }

    #[test]
    fn costs_are_never_divided_by_zero_or_by_a_part_of_the_leads() {
        let numbers = Numbers {
            chats: 9,
            phones: 3,
            visits: 1,
            sales: 0,
        };
        let costs = |period| {
            let counted = [(Some(1), numbers), (None, numbers)];
            let report = Report::new(vec![campaign()], &counted, period, day("2026-12-22"));
            assert_eq!((report.total.chats, report.total_spend), (18, Some(1000)));
            assert_eq!(report.rows[1].costs, Costs::default()); // Direct
            report.rows[0].costs
        };
        let all = costs(Period::default());
        assert_eq!(all.per_lead, Some(333));
        assert_eq!((all.per_visit, all.per_sale), (Some(1000), None));
        let period = |from, to| Period {
            from: Some(day(from)),
            to: Some(day(to)),
        };
        assert_eq!(costs(period("2026-12-01", "2026-12-20")), all);
        for part in [
            period("2026-12-02", "2026-12-31"),
            period("2026-12-01", "2026-12-19"),
        ] {
            let costs = costs(part);
            assert_eq!((costs.spend, costs.per_lead), (Some(1000), None));
        }
    }

    #[test]
    fn a_spreadsheet_never_sees_a_formula() {
        let report = Report::new(vec![campaign()], &[], Period::default(), day("2026-12-22"));
        let csv = report.csv(day("2026-12-22"), true);
        assert!(csv.contains("\"'=HYPERLINK(\"\"x\"\")\",\"Facebook\",\"Ended\""));
        assert!(csv.contains("Ad spend") && csv.contains("\"1000\""));
        let csv = report.csv(day("2026-12-22"), false);
        assert!(!csv.contains("spend") && !csv.contains("Cost") && !csv.contains("1000"));
        for text in ["=1", "+1", "-1", "@SUM(1)", " =1", "\t=1", "＝1"] {
            assert!(csv_cell(text).starts_with("\"'"), "{text}");
        }
        assert_eq!(csv_cell("2 BHK, Baner"), "\"2 BHK, Baner\"");
    }

    #[test]
    fn ad_spend_is_read_and_shown_in_rupees() {
        assert_eq!(parse_spend("₹1,25,000"), Ok(Some(125_000)));
        assert_eq!(parse_spend("0"), Ok(Some(0)));
        assert_eq!(parse_spend(" "), Ok(None));
        for text in ["-5", "1.5", "many", "99999999999"] {
            assert_eq!(parse_spend(text), Err(()), "{text}");
        }
        for (amount, text) in [
            (0, "₹0"),
            (999, "₹999"),
            (25_000, "₹25,000"),
            (125_000, "₹1,25,000"),
            (10_000_000, "₹1,00,00,000"),
        ] {
            assert_eq!(rupees(amount), text);
        }
    }

    #[test]
    fn the_qr_code_is_a_picture() {
        let picture = qr_code("https://example.com/c/demo-homes?ad=abc").unwrap();
        assert!(picture.contains("<svg") && !picture.contains("example.com"));
    }
}
