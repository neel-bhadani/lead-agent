//! Cards shown with a reply. They are built from the database, never from the
//! AI's words, so a buyer can trust what is on them.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::projects::{Closest, Feature, FieldValue, LAKH, Project};
use crate::store::Visit;
use crate::tools::long_date;

/// More would make the cards too long on a phone.
const MAX_FEATURES: usize = 4;

/// The details are already text, so every channel shows the same thing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "card", rename_all = "snake_case")]
pub enum Card {
    Property {
        name: String,
        area: String,
        kind: String,
        /// None for plots, shops and offices.
        bhk: Option<String>,
        price: String,
        // Cards saved before these existed don't have them.
        #[serde(default)]
        size: Option<String>,
        #[serde(default)]
        possession: Option<String>,
        #[serde(default)]
        features: Vec<String>,
        /// How it differs from what the buyer asked for. Empty for an exact match.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        differences: Vec<String>,
    },
    /// A visit the buyer still has to confirm.
    PendingVisit {
        project_name: String,
        date: String,
        time: String,
    },
}

impl Card {
    /// `wanted` are the ids of the custom fields the buyer searched for. They come first.
    pub fn property(project: &Project, wanted: &[u32]) -> Self {
        let mut features: Vec<&Feature> = project
            .features
            .iter()
            // "Garden: No" is not a reason to visit, so it only shows if asked for.
            .filter(|f| f.value != FieldValue::YesNo(false) || wanted.contains(&f.field.id))
            .collect();
        features.sort_by_key(|f| !wanted.contains(&f.field.id));

        Self::Property {
            name: project.name.clone(),
            area: project.area.clone(),
            kind: project.kind.name().to_string(),
            bhk: project.bhk.map(|n| format!("{n} BHK")),
            price: price_text(project.price_rupees),
            size: project.size_sqft.map(size_text),
            possession: project
                .possession_date
                .map(|date| date.format("%-d %b %Y").to_string()),
            features: features
                .into_iter()
                .take(MAX_FEATURES)
                .map(|f| match f.value {
                    FieldValue::YesNo(true) => f.field.name.clone(),
                    _ => format!("{}: {}", f.field.name, f.value),
                })
                .collect(),
            differences: vec![],
        }
    }

    /// For a property that is offered because nothing matches exactly.
    pub fn closest(closest: &Closest, wanted: &[u32]) -> Self {
        let mut card = Self::property(&closest.project, wanted);
        if let Self::Property { differences, .. } = &mut card {
            differences.clone_from(&closest.differences);
        }
        card
    }

    fn property_name(&self) -> Option<&str> {
        match self {
            Self::Property { name, .. } => Some(name),
            Self::PendingVisit { .. } => None,
        }
    }

    fn is_closest(&self) -> bool {
        matches!(self, Self::Property { differences, .. } if !differences.is_empty())
    }

    /// Adds the cards of one more tool call to a reply. Each property is shown once, and
    /// closest options go away when a later search or list finds real results.
    pub fn add(cards: &mut Vec<Self>, new: Vec<Self>) {
        let found = new
            .iter()
            .any(|card| card.property_name().is_some() && !card.is_closest());
        cards.retain(|card| {
            let again = card.property_name().is_some()
                && new
                    .iter()
                    .any(|n| n.property_name() == card.property_name());
            !again && !(found && card.is_closest())
        });
        cards.extend(new);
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
                size,
                possession,
                features,
                differences,
            } => {
                write!(f, "Property: {name}, {area}, ")?;
                if let Some(bhk) = bhk {
                    write!(f, "{bhk} ")?;
                }
                write!(f, "{kind}, {price}")?;
                if let Some(size) = size {
                    write!(f, ", {size}")?;
                }
                if let Some(date) = possession {
                    write!(f, ", possession {date}")?;
                }
                for feature in features {
                    write!(f, ", {feature}")?;
                }
                if !differences.is_empty() {
                    write!(f, " (not an exact match: {})", differences.join(", "))?;
                }
                Ok(())
            }
            Self::PendingVisit {
                project_name,
                date,
                time,
            } => write!(f, "Visit to confirm: {project_name} on {date} at {time}"),
        }
    }
}

/// 1050 becomes "1,050 sq ft".
pub fn size_text(sqft: u32) -> String {
    format!("{} sq ft", with_commas(sqft.into()))
}

pub fn with_commas(number: u64) -> String {
    let digits = number.to_string();
    // Indian style: the last three digits, then groups of two.
    let (start, end) = digits.split_at(digits.len().saturating_sub(3));
    let mut text = String::new();
    for (i, digit) in start.chars().enumerate() {
        if i > 0 && (start.len() - i).is_multiple_of(2) {
            text.push(',');
        }
        text.push(digit);
    }
    let comma = if start.is_empty() { "" } else { "," };
    format!("{text}{comma}{end}")
}

/// 8500000 becomes "₹85 lakh" and 12500000 becomes "₹1.25 crore". Never rounded.
pub fn price_text(rupees: u64) -> String {
    if rupees < LAKH {
        return format!("₹{}", with_commas(rupees));
    }
    let (unit, name) = if rupees < 100 * LAKH {
        (LAKH, "lakh")
    } else {
        (100 * LAKH, "crore")
    };
    let digits = unit.ilog10() as usize;
    let decimals = format!("{:0digits$}", rupees % unit);
    match decimals.trim_end_matches('0') {
        "" => format!("₹{} {name}", rupees / unit),
        decimals => format!("₹{}.{decimals} {name}", rupees / unit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{CustomField, FieldKind, first_fake_projects};

    #[test]
    fn sizes_have_indian_commas() {
        let sizes = [450, 1050, 24000, 120000, 1234567].map(size_text);
        let expected = ["450", "1,050", "24,000", "1,20,000", "12,34,567"];
        assert_eq!(sizes, expected.map(|size| format!("{size} sq ft")));
    }

    #[test]
    fn cards_show_what_the_buyer_asked_for_first() {
        let feature = |id, name: &str, value| Feature {
            field: CustomField {
                id,
                name: name.to_string(),
                kind: FieldKind::Text,
                searchable: true,
                active: true,
            },
            value,
        };
        let mut project = first_fake_projects().remove(0);
        project.features = vec![
            feature(1, "Garden", FieldValue::YesNo(false)),
            feature(2, "Floor", FieldValue::Number(5.0)),
            feature(3, "Lift", FieldValue::YesNo(true)),
        ];
        let features = |wanted: &[u32]| match Card::property(&project, wanted) {
            Card::Property { features, .. } => features,
            other => panic!("expected a property, got {other:?}"),
        };

        assert_eq!(features(&[]), ["Floor: 5", "Lift"]);
        assert_eq!(features(&[3]), ["Lift", "Floor: 5"]);
        assert_eq!(features(&[1]), ["Garden: No", "Floor: 5", "Lift"]);
    }

    #[test]
    fn cards_saved_before_step_7_still_open() {
        let json = r#"{"card":"property","name":"Demo","area":"Baner","kind":"Flat",
            "bhk":"2 BHK","price":"₹85 lakh"}"#;
        let card: Card = serde_json::from_str(json).unwrap();
        assert_eq!(
            card.to_string(),
            "Property: Demo, Baner, 2 BHK Flat, ₹85 lakh"
        );
    }

    #[test]
    fn prices_are_easy_to_read() {
        let prices = [85, 100, 105, 125, 150, 1000].map(|lakh| price_text(lakh * LAKH));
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

    #[test]
    fn prices_from_a_crm_are_not_rounded() {
        assert_eq!(price_text(8_845_000), "₹88.45 lakh");
        assert_eq!(price_text(12_345_678), "₹1.2345678 crore");
        assert_eq!(price_text(1_000), "₹1,000");
        assert_eq!(price_text(10_050_000), "₹1.005 crore");
    }
}
