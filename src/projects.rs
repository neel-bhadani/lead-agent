//! Properties, the builder's custom fields, and the search rules.

use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::cards::price_text;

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

/// Rupees in one lakh.
pub const LAKH: u64 = 100_000;

/// One property. None means the
/// builder has not filled it in, so nobody may guess it.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: u32,
    pub name: String,
    pub status: Availability,
    pub area: String,
    pub kind: Kind,
    pub bhk: Option<u8>,
    pub price_rupees: u64,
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
    /// In rupees.
    pub max_price: u64,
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
            && project.price_rupees <= self.max_price
            && self.kind.is_none_or(|kind| project.kind == kind)
            && self.bhk.is_none_or(|bhk| project.bhk == Some(bhk))
            // A missing detail is not a match: we can't promise it.
            && self.features.iter().all(|wish| wish.is_met_by(project))
    }

    /// Up to three available properties to offer when nothing matches. A property of
    /// another type, more than 15% over the budget or with another BHK is only used if
    /// there is nothing better, in that order. `fields` are the builder's own fields.
    pub fn closest(&self, all: Vec<Project>, fields: &[CustomField]) -> Vec<Closest> {
        let limit = self.max_price + self.max_price * 15 / 100;
        let compromise = |project: &Project| {
            (
                self.is_other_type(project),
                project.price_rupees > limit,
                self.is_other_bhk(project),
            )
        };
        let mut found = all;
        found.retain(|project| project.status == Availability::Available);
        let Some(smallest) = found.iter().map(compromise).min() else {
            return vec![];
        };
        found.retain(|project| compromise(project) == smallest);
        found.sort_by_key(|project| {
            let unmet = self.features.iter().filter(|w| !w.is_met_by(project));
            (
                self.bhk.unwrap_or(0).abs_diff(project.bhk.unwrap_or(0)),
                !same(&project.area, &self.area),
                project.price_rupees.saturating_sub(self.max_price),
                unmet.count(),
                project.price_rupees.abs_diff(self.max_price),
            )
        });
        found.truncate(3);
        found
            .into_iter()
            .map(|project| Closest {
                differences: self.differences(&project, fields),
                project,
            })
            .collect()
    }

    /// Without a type, a buyer who gave a BHK wants a flat or a villa.
    fn is_other_type(&self, project: &Project) -> bool {
        match self.kind {
            Some(kind) => project.kind != kind,
            None => !project.kind.has_bhk(),
        }
    }

    fn is_other_bhk(&self, project: &Project) -> bool {
        self.bhk.is_some() && project.bhk != self.bhk
    }

    /// Everything about `project` that is not what the buyer asked for.
    fn differences(&self, project: &Project, fields: &[CustomField]) -> Vec<String> {
        let mut texts = vec![];
        if self.is_other_type(project) {
            let wanted = self.kind.map_or("Flat or Villa", |kind| kind.name());
            texts.push(format!("{}, not {wanted}", project.kind.name()));
        }
        if let Some(wanted) = self.bhk.filter(|_| self.is_other_bhk(project)) {
            texts.push(match project.bhk {
                Some(bhk) => format!("{bhk} BHK, not {wanted} BHK"),
                None => "BHK not known".to_string(),
            });
        }
        // Without the wanted area, because that is the AI's text.
        if !same(&project.area, &self.area) {
            texts.push(format!("In another area: {}", project.area));
        }
        if project.price_rupees > self.max_price {
            let above = price_text(project.price_rupees - self.max_price);
            texts.push(format!("{above} above your budget"));
        }
        for wish in self.features.iter().filter(|w| !w.is_met_by(project)) {
            let value = project
                .features
                .iter()
                .find(|f| f.field.id == wish.field_id);
            let name = fields.iter().find(|field| field.id == wish.field_id);
            texts.extend(match (value, name) {
                (Some(f), _) => Some(format!("{}: {}", f.field.name, f.value)),
                (None, Some(field)) => Some(format!("{}: not known", field.name)),
                (None, None) => None,
            });
        }
        texts
    }
}

/// An available property that is not an exact match.
#[derive(Debug, PartialEq)]
pub struct Closest {
    pub project: Project,
    /// For the buyer, such as "In another area: Wakad". Never empty.
    pub differences: Vec<String>,
}

impl FeatureWish {
    fn is_met_by(&self, project: &Project) -> bool {
        let mut features = project.features.iter();
        features.any(|f| f.field.id == self.field_id && self.wish.accepts(&f.value))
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

/// Properties to offer instead of a sold one.
pub struct Similar {
    pub projects: Vec<Project>,
    /// True if nothing with the same BHK fits, so these have another one.
    pub different_bhk: bool,
}

/// Up to three available properties of the same type as `sold`: the same area first,
/// then the closest price. Another BHK only counts if nothing with the same BHK fits.
/// Without a budget from the buyer they may cost up to a quarter more than the sold one.
pub fn similar(sold: &Project, all: Vec<Project>, budget: Option<u64>) -> Similar {
    let max_price = budget.unwrap_or(sold.price_rupees + sold.price_rupees / 4);
    let mut found = all;
    found.retain(|project| {
        project.status == Availability::Available
            && project.kind == sold.kind
            && project.price_rupees <= max_price
    });
    let different_bhk = !found.is_empty() && found.iter().all(|p| p.bhk != sold.bhk);
    if !different_bhk {
        found.retain(|project| project.bhk == sold.bhk);
    }
    found.sort_by_key(|project| {
        (
            !same(&project.area, &sold.area),
            project.price_rupees.abs_diff(sold.price_rupees),
        )
    });
    found.truncate(3);
    Similar {
        projects: found,
        different_bhk,
    }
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

fn detailed(
    fields: &[CustomField],
    project: Project,
    size: u32,
    possession: &str,
    features: &[(&str, FieldValue)],
) -> Project {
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
}

/// The custom fields of the second fake builder.
pub const VILLA_FIELDS: [(&str, FieldKind, bool); 3] = [
    ("Private garden", FieldKind::YesNo, true),
    ("Clubhouse", FieldKind::YesNo, true),
    ("Plot facing", FieldKind::Text, true),
];

/// The properties of the second fake builder. `fields` are the saved VILLA_FIELDS.
pub fn fake_villas_and_plots(fields: &[CustomField]) -> Vec<Project> {
    let yes = FieldValue::YesNo(true);
    let facing = |text: &str| ("Plot facing", FieldValue::Text(text.to_string()));
    let garden = ("Private garden", yes.clone());
    let clubhouse = ("Clubhouse", yes);
    vec![
        detailed(
            fields,
            fake("Demo Hillside Villa", Kind::Villa, "Bavdhan", Some(4), 310),
            3100,
            "2027-08-31",
            &[garden.clone(), clubhouse.clone()],
        ),
        detailed(
            fields,
            fake("Demo Garden Villa", Kind::Villa, "Mulshi", Some(3), 195),
            2200,
            "2027-05-31",
            &[garden],
        ),
        detailed(
            fields,
            fake("Demo Valley Plot", Kind::Plot, "Mulshi", None, 48),
            2000,
            "2027-02-28",
            &[facing("East")],
        ),
        detailed(
            fields,
            fake("Demo Lakeside Plot", Kind::Plot, "Mulshi", None, 72),
            3000,
            "2027-02-28",
            &[facing("North"), clubhouse],
        ),
    ]
}

/// Six more, each with different custom features. `fields` are the saved FAKE_FIELDS.
pub fn more_fake_projects(fields: &[CustomField]) -> Vec<Project> {
    let number = FieldValue::Number;
    let yes = FieldValue::YesNo(true);
    let text = |text: &str| FieldValue::Text(text.to_string());
    let list = |items: &[&str]| FieldValue::List(items.iter().map(|i| i.to_string()).collect());

    vec![
        detailed(
            fields,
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
            fields,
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
            fields,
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
            fields,
            fake("Demo Meadow Plot", Kind::Plot, "Talegaon", None, 60),
            2400,
            "2027-01-31",
            &[
                ("Corner plot", yes.clone()),
                ("Road width (ft)", number(30.0)),
            ],
        ),
        detailed(
            fields,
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
            fields,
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

fn fake(name: &str, kind: Kind, area: &str, bhk: Option<u8>, price_lakh: u64) -> Project {
    Project {
        id: 0, // the database gives the real one
        name: name.to_string(),
        status: Availability::Available,
        area: area.to_string(),
        kind,
        bhk,
        price_rupees: price_lakh * LAKH,
        size_sqft: None,
        possession_date: None,
        features: vec![],
    }
}

/// What a list of properties is limited to. None means everything.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListFilter {
    pub kind: Option<Kind>,
    pub area: Option<String>,
    pub bhk: Option<u8>,
}

impl ListFilter {
    pub fn matches(&self, project: &Project) -> bool {
        self.kind.is_none_or(|kind| project.kind == kind)
            && self
                .area
                .as_ref()
                .is_none_or(|area| same(area, &project.area))
            && self.bhk.is_none_or(|bhk| project.bhk == Some(bhk))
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
        let names = |budget| {
            let found = similar(&sold, all.clone(), budget);
            let names: Vec<_> = found.projects.into_iter().map(|p| p.name).collect();
            (names.join(", "), found.different_bhk)
        };

        // The same BHK wins over the same area.
        assert_eq!(names(None), ("Demo Riverside Flats".to_string(), false));
        // Nothing with 3 BHK fits this budget: the same area first, then the closest price.
        let others = "Demo Green Heights, Demo Sunrise Homes, Demo Lake View";
        assert_eq!(names(Some(100 * LAKH)), (others.to_string(), true));
        assert_eq!(names(Some(10 * LAKH)), (String::new(), false));
    }

    #[test]
    fn the_closest_ones_say_how_they_differ() {
        let fields: Vec<CustomField> = (1..)
            .zip(FAKE_FIELDS)
            .map(|(id, (name, kind, searchable))| CustomField {
                id,
                name: name.to_string(),
                kind,
                searchable,
                active: true,
            })
            .collect();
        let mut all = first_fake_projects();
        all.extend(more_fake_projects(&fields));
        let search = |kind, area: &str, bhk, lakh: u64| Search {
            kind,
            area: area.to_string(),
            bhk,
            max_price: lakh * LAKH,
            features: vec![],
        };
        let closest = |search: &Search| -> Vec<String> {
            let found = search.closest(all.clone(), &fields).into_iter();
            found
                .map(|c| format!("{} | {}", c.project.name, c.differences.join(" | ")))
                .collect()
        };

        // The same type and BHK, up to 15% more, and the same area first.
        assert_eq!(
            closest(&search(None, "Baner", Some(2), 80)),
            [
                "Demo Green Heights | ₹5 lakh above your budget",
                "Demo Lake View | In another area: Wakad",
                "Demo Sunrise Homes | In another area: Kharadi | ₹12 lakh above your budget",
            ]
        );
        // No 3 BHK costs up to 103.5 lakh, so another BHK is offered.
        assert_eq!(
            closest(&search(Some(Kind::Flat), "Wakad", Some(3), 90)),
            [
                "Demo Lake View | 2 BHK, not 3 BHK",
                "Demo Green Heights | 2 BHK, not 3 BHK | In another area: Baner",
                "Demo Sunrise Homes | 2 BHK, not 3 BHK | In another area: Kharadi | ₹2 lakh above your budget",
            ]
        );
        // The only villa costs much more, but another type is worse.
        assert_eq!(
            closest(&search(Some(Kind::Villa), "Baner", Some(4), 200)),
            ["Demo Orchard Villa | ₹75 lakh above your budget"]
        );
        // A missing feature is said to be unknown, not missing.
        let mut garden = search(Some(Kind::Flat), "Baner", Some(2), 85);
        garden.features = vec![FeatureWish {
            field_id: 5,
            wish: Wish::YesNo(true),
        }];
        assert_eq!(
            closest(&garden)[0],
            "Demo Green Heights | Garden: not known"
        );

        for project in &mut all {
            project.status = match project.kind {
                Kind::Plot => Availability::Available,
                Kind::Flat => Availability::Sold,
                _ => Availability::Hidden,
            };
        }
        let left = search(None, "Baner", Some(2), 90).closest(all.clone(), &fields);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].differences[0], "Plot, not Flat or Villa");
        all.retain(|project| project.kind != Kind::Plot);
        let left = search(None, "Baner", Some(2), 90).closest(all, &fields);
        assert_eq!(left, []);
    }
}
