//! Cards shown with a reply. They are built from the database, never from the
//! AI's words, so a buyer can trust what is on them.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::projects::Project;
use crate::store::Visit;
use crate::tools::long_date;

/// The details are already text, so every channel shows the same thing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "card", rename_all = "snake_case")]
pub enum Card {
    Property {
        name: String,
        area: String,
        kind: String,
        bhk: String,
        price: String,
    },
    /// A visit the buyer still has to confirm.
    PendingVisit {
        project_name: String,
        date: String,
        time: String,
    },
}

impl Card {
    pub fn property(project: &Project) -> Self {
        Self::Property {
            name: project.name.clone(),
            area: project.area.clone(),
            kind: project.kind.clone(),
            bhk: format!("{} BHK", project.bhk),
            price: price_text(project.price_lakh),
        }
    }

    pub fn pending_visit(visit: &Visit) -> Self {
        Self::PendingVisit {
            project_name: visit.project_name.clone(),
            date: long_date(visit.date),
            time: visit.time.format("%H:%M").to_string(),
        }
    }
}

/// One line of text, for the terminal chat and the dashboard.
impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Property {
                name,
                area,
                kind,
                bhk,
                price,
            } => write!(f, "Property: {name}, {area}, {bhk} {kind}, {price}"),
            Self::PendingVisit {
                project_name,
                date,
                time,
            } => write!(f, "Visit to confirm: {project_name} on {date} at {time}"),
        }
    }
}

/// 85 becomes "₹85 lakh" and 125 becomes "₹1.25 crore".
pub fn price_text(lakh: u32) -> String {
    if lakh < 100 {
        return format!("₹{lakh} lakh");
    }
    let decimals = format!("{:02}", lakh % 100);
    match decimals.trim_end_matches('0') {
        "" => format!("₹{} crore", lakh / 100),
        decimals => format!("₹{}.{decimals} crore", lakh / 100),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_are_easy_to_read() {
        let prices = [85, 100, 105, 125, 150, 1000].map(price_text);
        let expected = [
            "₹85 lakh",
            "₹1 crore",
            "₹1.05 crore",
            "₹1.25 crore",
            "₹1.5 crore",
            "₹10 crore",
        ];
        assert_eq!(prices, expected);
    }
}
