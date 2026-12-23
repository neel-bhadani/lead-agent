//! Properties, the builder's custom fields, and the search rules.

use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// The type of a property.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Flat,
    Villa,
    Plot,
    Shop,
    Office,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Flat,
        Self::Villa,
        Self::Plot,
        Self::Shop,
        Self::Office,
    ];

    pub fn name(&self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Villa => "Villa",
            Self::Plot => "Plot",
            Self::Shop => "Shop",
            Self::Office => "Office",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Only homes are sold by number of bedrooms.
    pub fn has_bhk(&self) -> bool {
        matches!(self, Self::Flat | Self::Villa)
    }
}

/// If a property can be sold right now. The database refuses any other word.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Availability {
    Available,
    /// Buyers who ask are told that it is sold.
    Sold,
    /// Buyers never hear about it.
    Hidden,
}

impl Availability {
    pub const ALL: [Self; 3] = [Self::Available, Self::Sold, Self::Hidden];

    pub fn name(&self) -> &'static str {
        match self {
            Self::Available => "Available",
            Self::Sold => "Sold",
            Self::Hidden => "Hidden",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.name() == name)
    }
}

/// One property. Prices are in lakh rupees (85 = Rs 85 lakh). None means the
/// builder has not filled it in, so nobody may guess it.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: u32,
    pub name: String,
    pub status: Availability,
    pub area: String,
    pub kind: Kind,
    pub bhk: Option<u8>,
    pub price_lakh: u32,
    pub size_sqft: Option<u32>,
    pub possession_date: Option<NaiveDate>,
    pub features: Vec<Feature>,
}

/// An extra detail defined by the builder, such as Parking.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomField {
    pub id: u32,
    pub name: String,
    pub kind: FieldKind,
    /// If buyers can search by it. Other fields are only shown.
    pub searchable: bool,
    /// A field that is off is used nowhere, but the database keeps its values.
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FieldKind {
    Text,
    Number,
    YesNo,
    List,
}

impl FieldKind {
    pub const ALL: [Self; 4] = [Self::Text, Self::Number, Self::YesNo, Self::List];

    /// Used in the database and in forms.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::YesNo => "yes_no",
            Self::List => "list",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Number => "Number",
            Self::YesNo => "Yes or no",
            Self::List => "List",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }
}

/// The value of one custom field for one property.
#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    pub field: CustomField,
    pub value: FieldValue,
}

/// `untagged` means it is saved as plain JSON: "East", 2, true or ["Gym"].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldValue {
    YesNo(bool),
    Number(f64),
    Text(String),
    List(Vec<String>),
}

impl fmt::Display for FieldValue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::YesNo(true) => write!(f, "Yes"),
            Self::YesNo(false) => write!(f, "No"),
            Self::Number(number) => write!(f, "{number}"),
            Self::Text(text) => write!(f, "{text}"),
            Self::List(items) => write!(f, "{}", items.join(", ")),
        }
    }
}

/// What a buyer is looking for. None means it doesn't matter.
#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    pub kind: Option<Kind>,
    pub area: String,
    pub bhk: Option<u8>,
    pub max_price_lakh: u32,
    pub features: Vec<FeatureWish>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FeatureWish {
    pub field_id: u32,
    pub wish: Wish,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Wish {
    /// Upper and lower limits, both included.
    Number {
        min: Option<f64>,
        max: Option<f64>,
    },
    YesNo(bool),
    /// The text must contain this.
    Text(String),
    /// The list must have all of these.
    List(Vec<String>),
}

impl Search {
    pub fn matches(&self, project: &Project) -> bool {
        project.status == Availability::Available
            && same(&project.area, &self.area)
            && project.price_lakh <= self.max_price_lakh
            && self.kind.is_none_or(|kind| project.kind == kind)
            && self.bhk.is_none_or(|bhk| project.bhk == Some(bhk))
            // A missing detail is not a match: we can't promise it.
            && self.features.iter().all(|wish| {
                project
                    .features
                    .iter()
                    .any(|f| f.field.id == wish.field_id && wish.wish.accepts(&f.value))
            })
    }
}

impl Wish {
    fn accepts(&self, value: &FieldValue) -> bool {
        match (self, value) {
            (Self::Number { min, max }, FieldValue::Number(number)) => {
                min.is_none_or(|min| *number >= min) && max.is_none_or(|max| *number <= max)
            }
            (Self::YesNo(wanted), FieldValue::YesNo(value)) => wanted == value,
            (Self::Text(wanted), FieldValue::Text(value)) => {
                value.to_lowercase().contains(&wanted.to_lowercase())
            }
            (Self::List(wanted), FieldValue::List(items)) => {
                wanted.iter().all(|w| items.iter().any(|i| same(i, w)))
            }
            _ => false,
        }
    }
}

/// Up to three available properties of the same type as `sold`: the same area first,
/// then the same BHK, then the closest price. Without a budget from the buyer they may
/// cost up to a quarter more than the sold one.
pub fn similar(sold: &Project, all: Vec<Project>, budget_lakh: Option<u32>) -> Vec<Project> {
    let max_price = budget_lakh.unwrap_or(sold.price_lakh + sold.price_lakh / 4);
    let mut found = all;
    found.retain(|project| {
        project.status == Availability::Available
            && project.kind == sold.kind
            && project.price_lakh <= max_price
    });
    found.sort_by_key(|project| {
        (
            !same(&project.area, &sold.area),
            project.bhk != sold.bhk,
            project.price_lakh.abs_diff(sold.price_lakh),
        )
    });
    found.truncate(3);
    found
}

/// Compares names in any letter case.
pub fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

// Fake data for the database seed.

/// The custom fields of the fake properties: name, type and if it is searchable.
pub const FAKE_FIELDS: [(&str, FieldKind, bool); 10] = [
    ("Parking spaces", FieldKind::Number, true),
    ("Floor", FieldKind::Number, true),
    ("Amenities", FieldKind::List, true),
    ("Balcony", FieldKind::YesNo, true),
    ("Garden", FieldKind::YesNo, true),
    ("Facing", FieldKind::Text, true),
    ("Corner plot", FieldKind::YesNo, true),
    ("Road width (ft)", FieldKind::Number, false),
    ("Shop front (ft)", FieldKind::Number, false),
    ("Power backup", FieldKind::YesNo, true),
];

/// The first four fake flats, with few details on purpose.
pub fn first_fake_projects() -> Vec<Project> {
    vec![
        fake("Demo Green Heights", Kind::Flat, "Baner", Some(2), 85),
        fake("Demo Sky Towers", Kind::Flat, "Baner", Some(3), 125),
        fake("Demo Lake View", Kind::Flat, "Wakad", Some(2), 70),
        fake("Demo Palm Court", Kind::Flat, "Hinjewadi", Some(1), 45),
    ]
}

/// Six more, each with different custom features. `fields` are the saved FAKE_FIELDS.
pub fn more_fake_projects(fields: &[CustomField]) -> Vec<Project> {
    let detailed = |project: Project, size, possession: &str, features: &[(&str, FieldValue)]| {
        let features = features
            .iter()
            .filter_map(|(name, value)| {
                let field = fields.iter().find(|field| same(&field.name, name))?;
                Some(Feature {
                    field: field.clone(),
                    value: value.clone(),
                })
            })
            .collect();
        Project {
            size_sqft: Some(size),
            possession_date: possession.parse().ok(),
            features,
            ..project
        }
    };
    let number = FieldValue::Number;
    let yes = FieldValue::YesNo(true);
    let text = |text: &str| FieldValue::Text(text.to_string());
    let list = |items: &[&str]| FieldValue::List(items.iter().map(|i| i.to_string()).collect());

    vec![
        detailed(
            fake("Demo Sunrise Homes", Kind::Flat, "Kharadi", Some(2), 92),
            1050,
            "2027-06-30",
            &[
                ("Floor", number(7.0)),
                ("Parking spaces", number(1.0)),
                ("Amenities", list(&["Gym", "Swimming pool"])),
            ],
        ),
        detailed(
            fake("Demo Riverside Flats", Kind::Flat, "Kharadi", Some(3), 118),
            1480,
            "2027-12-31",
            &[
                ("Balcony", yes.clone()),
                ("Facing", text("East")),
                ("Amenities", list(&["Club house", "Play area"])),
            ],
        ),
        detailed(
            fake("Demo Orchard Villa", Kind::Villa, "Baner", Some(4), 275),
            2800,
            "2027-03-31",
            &[
                ("Garden", yes.clone()),
                ("Parking spaces", number(2.0)),
                ("Facing", text("North-east")),
            ],
        ),
        detailed(
            fake("Demo Meadow Plot", Kind::Plot, "Talegaon", None, 60),
            2400,
            "2027-01-31",
            &[
                ("Corner plot", yes.clone()),
                ("Road width (ft)", number(30.0)),
            ],
        ),
        detailed(
            fake("Demo Market Shop", Kind::Shop, "Hinjewadi", None, 80),
            450,
            "2027-04-30",
            &[
                ("Shop front (ft)", number(18.0)),
                ("Facing", text("Main road")),
                ("Power backup", yes.clone()),
            ],
        ),
        detailed(
            fake("Demo Tech Office", Kind::Office, "Baner", None, 160),
            1200,
            "2027-09-30",
            &[
                ("Power backup", yes),
                ("Parking spaces", number(4.0)),
                ("Amenities", list(&["Lift", "Cafeteria"])),
            ],
        ),
    ]
}

fn fake(name: &str, kind: Kind, area: &str, bhk: Option<u8>, price_lakh: u32) -> Project {
    Project {
        id: 0, // the database gives the real one
        name: name.to_string(),
        status: Availability::Available,
        area: area.to_string(),
        kind,
        bhk,
        price_lakh,
        size_sqft: None,
        possession_date: None,
        features: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_type_of_feature_is_matched_in_its_own_way() {
        let number = |min, max| Wish::Number { min, max };
        let text = |t: &str| t.to_string();
        let two = FieldValue::Number(2.0);
        let gym = FieldValue::List(vec![text("Gym"), text("Pool")]);
        let east = FieldValue::Text(text("North-East"));

        assert!(number(Some(2.0), None).accepts(&two));
        assert!(number(Some(1.0), Some(2.0)).accepts(&two));
        assert!(!number(Some(3.0), None).accepts(&two));
        assert!(!number(None, Some(1.0)).accepts(&two));
        assert!(Wish::YesNo(true).accepts(&FieldValue::YesNo(true)));
        assert!(!Wish::YesNo(true).accepts(&FieldValue::YesNo(false)));
        assert!(Wish::Text(text("east")).accepts(&east));
        assert!(!Wish::Text(text("west")).accepts(&east));
        assert!(Wish::List(vec![text("gym")]).accepts(&gym));
        assert!(!Wish::List(vec![text("gym"), text("lift")]).accepts(&gym));
        assert!(!Wish::YesNo(true).accepts(&two)); // different types never match
    }

    #[test]
    fn values_are_saved_as_plain_json() {
        for (value, json) in [
            (FieldValue::YesNo(true), "true"),
            (FieldValue::Number(2.5), "2.5"),
            (FieldValue::Text("true".to_string()), "\"true\""),
            (FieldValue::List(vec!["Gym".to_string()]), "[\"Gym\"]"),
        ] {
            assert_eq!(serde_json::to_string(&value).unwrap(), json);
            assert_eq!(serde_json::from_str::<FieldValue>(json).unwrap(), value);
        }
    }

    #[test]
    fn similar_ones_are_available_the_same_type_and_affordable() {
        let mut all = first_fake_projects();
        all.extend(more_fake_projects(&[]));
        let sold = all[1].clone(); // Demo Sky Towers: Baner, 3 BHK, 125 lakh
        all[1].status = Availability::Sold;
        let names = |budget| -> Vec<String> {
            let found = similar(&sold, all.clone(), budget);
            found.into_iter().map(|project| project.name).collect()
        };

        // The same area first, then the same BHK, then the closest price.
        let expected = [
            "Demo Green Heights",
            "Demo Riverside Flats",
            "Demo Sunrise Homes",
        ];
        assert_eq!(names(None), expected);
        assert_eq!(names(Some(80)), ["Demo Lake View", "Demo Palm Court"]);
        assert!(names(Some(10)).is_empty());
    }
}
