//! Cards shown with a reply. They are built from the database, never from the
//! AI's words, so a buyer can trust what is on them.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::projects::{Closest, Feature, FieldValue, LAKH, Project, Unit, same};
use crate::store::Visit;
use crate::tools::long_date;

/// More would make the cards too long on a phone.
const MAX_FEATURES: usize = 4;
const MAX_UNITS: usize = 6;

/// The details are already text, so every channel shows the same thing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "card", rename_all = "snake_case")]
pub enum Card {
    Project {
        name: String,
        /// With the city, such as "Baner, Pune".
        area: String,
        kind: String,
        /// "Ready" and so on, if known.
        stage: Option<String>,
        possession: Option<String>,
        units: Vec<UnitLine>,
        /// How many more unit types there are.
        #[serde(default)]
        more: usize,
        /// How it differs from what the buyer asked for. Empty for an exact match.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        differences: Vec<String>,
    },
    /// Only in messages from before projects had unit types.
    Property {
        name: String,
        area: String,
        kind: String,
        bhk: Option<String>,
        price: String,
        #[serde(default)]
        size: Option<String>,
        #[serde(default)]
        possession: Option<String>,
        #[serde(default)]
        features: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        differences: Vec<String>,
    },
    /// A visit the buyer still has to confirm.
    PendingVisit {
        project_name: String,
        #[serde(default)]
        unit: Option<String>,
        date: String,
        time: String,
    },
}

/// One unit type on a card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitLine {
    /// Such as "2 BHK Flat".
    pub name: String,
    pub size: Option<String>,
    pub price: String,
    /// "4 left", only if the owner shows it to buyers.
    pub left: Option<String>,
    pub features: Vec<String>,
}

impl UnitLine {
    pub fn new(unit: &Unit, wanted: &[u32]) -> Self {
        let mut features: Vec<&Feature> = unit
            .features
            .iter()
            // "Garden: No" is not a reason to visit, so it only shows if asked for.
            .filter(|f| f.value != FieldValue::YesNo(false) || wanted.contains(&f.field.id))
            .collect();
        features.sort_by_key(|f| !wanted.contains(&f.field.id));
        Self {
            // The size has its own place, so it is not needed in the name.
            name: match unit.bhk {
                Some(bhk) => format!("{bhk} BHK {}", unit.kind.name()),
                None => unit.kind.name().to_string(),
            },
            size: unit.size_sqft.map(size_text),
            price: unit.price(),
            left: unit.units_left.map(|count| format!("{count} left")),
            features: features
                .into_iter()
                .take(MAX_FEATURES)
                .map(|f| match f.value {
                    FieldValue::YesNo(true) => f.field.name.clone(),
                    _ => format!("{}: {}", f.field.name, f.value),
                })
                .collect(),
        }
    }
}

impl Card {
    /// A project with the unit types that are in it. `wanted` are the ids of the custom
    /// fields the buyer searched for. They come first.
    pub fn project(project: &Project, wanted: &[u32]) -> Self {
        let units = project.units.iter().take(MAX_UNITS);
        Self::Project {
            name: project.name.clone(),
            area: match &project.city {
                Some(city) if !same(city, &project.area) => format!("{}, {city}", project.area),
                _ => project.area.clone(),
            },
            kind: project.kind.name().to_string(),
            stage: project.stage.map(|stage| stage.name().to_string()),
            possession: project
                .possession_date
                .map(|date| date.format("%-d %b %Y").to_string()),
            units: units.map(|unit| UnitLine::new(unit, wanted)).collect(),
            more: project.units.len().saturating_sub(MAX_UNITS),
            differences: vec![],
        }
    }

    /// For a project that is offered because nothing matches exactly.
    pub fn closest(closest: &Closest, wanted: &[u32]) -> Self {
        let mut card = Self::project(&closest.project, wanted);
        if let Self::Project { differences, .. } = &mut card {
            differences.clone_from(&closest.differences);
        }
        card
    }

    pub fn project_name(&self) -> Option<&str> {
        match self {
            Self::Project { name, .. } | Self::Property { name, .. } => Some(name),
            Self::PendingVisit { .. } => None,
        }
    }

    fn is_closest(&self) -> bool {
        matches!(self, Self::Project { differences, .. } if !differences.is_empty())
    }

    /// Adds the cards of one more tool call to a reply. Each project is shown once, and
    /// closest options go away when a later search or list finds real results.
    pub fn add(cards: &mut Vec<Self>, new: Vec<Self>) {
        let found = new
            .iter()
            .any(|card| card.project_name().is_some() && !card.is_closest());
        cards.retain(|card| {
            let again = card.project_name().is_some()
                && new.iter().any(|n| n.project_name() == card.project_name());
            !again && !(found && card.is_closest())
        });
        cards.extend(new);
    }

    pub fn pending_visit(visit: &Visit) -> Self {
        Self::PendingVisit {
            project_name: visit.project_name.clone(),
            unit: Some(visit.unit.clone()),
            date: long_date(visit.date),
            time: visit.time.format("%H:%M").to_string(),
        }
    }
}

/// One line of text, for the terminal chat and the dashboard.
impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Project {
                name,
                area,
                kind,
                stage,
                possession,
                units,
                more,
                differences,
            } => {
                write!(f, "Project: {name}, {area}, {kind}")?;
                if let Some(stage) = stage {
                    write!(f, ", {stage}")?;
                }
                if let Some(date) = possession {
                    write!(f, ", possession {date}")?;
                }
                for unit in units {
                    write!(f, " | {}", unit.name)?;
                    let details = unit.size.iter().chain([&unit.price]).chain(&unit.left);
                    for detail in details.chain(&unit.features) {
                        write!(f, ", {detail}")?;
                    }
                }
                if *more > 0 {
                    write!(f, " | and {more} more")?;
                }
                not_exact(f, differences)
            }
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
                not_exact(f, differences)
            }
            Self::PendingVisit {
                project_name,
                unit,
                date,
                time,
            } => {
                write!(f, "Visit to confirm: {project_name}")?;
                if let Some(unit) = unit {
                    write!(f, " ({unit})")?;
                }
                write!(f, " on {date} at {time}")
            }
        }
    }
}

fn not_exact(f: &mut fmt::Formatter, differences: &[String]) -> fmt::Result {
    match differences.is_empty() {
        true => Ok(()),
        false => write!(f, " (not an exact match: {})", differences.join(", ")),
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
        project.units[0].features = vec![
            feature(1, "Garden", FieldValue::YesNo(false)),
            feature(2, "Floor", FieldValue::Number(5.0)),
            feature(3, "Lift", FieldValue::YesNo(true)),
        ];
        let features = |wanted: &[u32]| match Card::project(&project, wanted) {
            Card::Project { mut units, .. } => units.remove(0).features,
            other => panic!("expected a project, got {other:?}"),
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
