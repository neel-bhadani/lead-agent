//! Projects with their unit types, the builder's custom fields, and the search rules.

use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::cards::{price_text, size_text};

/// The type of a unit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Flat,
    #[serde(rename = "Individual house")]
    House,
    Villa,
    #[serde(rename = "Row house")]
    RowHouse,
    Plot,
    Shop,
    Office,
    Showroom,
    Warehouse,
    Other,
}

impl Kind {
    pub const ALL: [Self; 10] = [
        Self::Flat,
        Self::House,
        Self::Villa,
        Self::RowHouse,
        Self::Plot,
        Self::Shop,
        Self::Office,
        Self::Showroom,
        Self::Warehouse,
        Self::Other,
    ];

    pub fn name(&self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::House => "Individual house",
            Self::Villa => "Villa",
            Self::RowHouse => "Row house",
            Self::Plot => "Plot",
            Self::Shop => "Shop",
            Self::Office => "Office",
            Self::Showroom => "Showroom",
            Self::Warehouse => "Warehouse",
            Self::Other => "Other",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        let found = Self::ALL
            .into_iter()
            .find(|kind| kind.name().eq_ignore_ascii_case(name));
        // Other usual words, from a CRM or a CSV file.
        found.or(match name.to_lowercase().as_str() {
            "apartment" => Some(Self::Flat),
            "house" | "bungalow" => Some(Self::House),
            "rowhouse" => Some(Self::RowHouse),
            "godown" => Some(Self::Warehouse),
            _ => None,
        })
    }

    /// Only homes are sold by number of bedrooms.
    pub fn has_bhk(&self) -> bool {
        matches!(
            self,
            Self::Flat | Self::House | Self::Villa | Self::RowHouse
        )
    }
}

/// The type of a whole project. Its units can still be of any type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProjectType {
    Apartment,
    ResidentialBuilding,
    IndividualHouses,
    Villas,
    RowHouses,
    Commercial,
    MixedUse,
    Plots,
    Industrial,
    Other,
}

impl ProjectType {
    pub const ALL: [Self; 10] = [
        Self::Apartment,
        Self::ResidentialBuilding,
        Self::IndividualHouses,
        Self::Villas,
        Self::RowHouses,
        Self::Commercial,
        Self::MixedUse,
        Self::Plots,
        Self::Industrial,
        Self::Other,
    ];

    pub fn name(&self) -> &'static str {
        match self {
            Self::Apartment => "Apartment",
            Self::ResidentialBuilding => "Residential building",
            Self::IndividualHouses => "Individual houses",
            Self::Villas => "Villas",
            Self::RowHouses => "Row houses",
            Self::Commercial => "Commercial",
            Self::MixedUse => "Mixed use",
            Self::Plots => "Plots",
            Self::Industrial => "Industrial",
            Self::Other => "Other",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name().eq_ignore_ascii_case(name.trim()))
    }

    /// For a CRM that doesn't say it: what the units are.
    pub fn of_units(units: &[Unit]) -> Self {
        let Some(first) = units.first() else {
            return Self::Other;
        };
        if units.iter().any(|unit| unit.kind != first.kind) {
            return match units.iter().any(|unit| unit.kind.has_bhk()) {
                true => Self::MixedUse,
                false => Self::Commercial,
            };
        }
        match first.kind {
            Kind::Flat => Self::Apartment,
            Kind::House => Self::IndividualHouses,
            Kind::Villa => Self::Villas,
            Kind::RowHouse => Self::RowHouses,
            Kind::Plot => Self::Plots,
            Kind::Shop | Kind::Office | Kind::Showroom => Self::Commercial,
            Kind::Warehouse => Self::Industrial,
            Kind::Other => Self::Other,
        }
    }
}

/// How far the building work is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stage {
    Upcoming,
    UnderConstruction,
    Ready,
}

impl Stage {
    pub const ALL: [Self; 3] = [Self::Upcoming, Self::UnderConstruction, Self::Ready];

    pub fn name(&self) -> &'static str {
        match self {
            Self::Upcoming => "Upcoming",
            Self::UnderConstruction => "Under construction",
            Self::Ready => "Ready",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|stage| stage.name().eq_ignore_ascii_case(name.trim()))
    }
}

/// If a unit type can be sold right now. The database refuses any other word.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Availability {
    Available,
    /// Buyers who ask are told that it is sold out.
    SoldOut,
    /// Buyers never hear about it.
    Hidden,
}

impl Availability {
    pub const ALL: [Self; 3] = [Self::Available, Self::SoldOut, Self::Hidden];

    pub fn name(&self) -> &'static str {
        match self {
            Self::Available => "Available",
            Self::SoldOut => "Sold out",
            Self::Hidden => "Hidden",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.name().eq_ignore_ascii_case(name.trim()))
    }
}

/// Rupees in one lakh.
pub const LAKH: u64 = 100_000;

/// One project. None means the builder has not filled it in, so nobody may guess it.
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: u32,
    pub name: String,
    pub kind: ProjectType,
    pub area: String,
    pub city: Option<String>,
    pub address: Option<String>,
    pub stage: Option<Stage>,
    pub possession_date: Option<NaiveDate>,
    pub rera: Option<String>,
    pub description: Option<String>,
    pub amenities: Vec<String>,
    /// False is Hidden: buyers never hear about it or any of its units.
    pub active: bool,
    /// Made by the demo-data command.
    pub demo: bool,
    pub units: Vec<Unit>,
}

/// One type of unit in a project, such as all its 2 BHK flats. Not one single flat.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub id: u32,
    /// Such as "2 BHK Flat". Made by `name_units`, and different for each unit type of
    /// a project.
    pub label: String,
    pub kind: Kind,
    pub bhk: Option<u8>,
    pub size_sqft: Option<u32>,
    /// In rupees. The final price is never promised.
    pub price_from: u64,
    pub price_to: Option<u64>,
    pub units_left: Option<u32>,
    pub status: Availability,
    pub features: Vec<Feature>,
}

impl Unit {
    pub fn is_available(&self) -> bool {
        self.status == Availability::Available
    }

    /// Always "from", because nobody may promise a final price.
    pub fn price(&self) -> String {
        match self.price_to {
            Some(to) => format!("from {} to {}", price_text(self.price_from), price_text(to)),
            None => format!("from {}", price_text(self.price_from)),
        }
    }

    /// Its longest name. Two unit types of one project may not have the same.
    pub fn full_name(&self) -> String {
        let [_, _, name] = self.names();
        name
    }

    /// If somebody who wanted `other` could want this one.
    fn is_like(&self, other: &Self) -> bool {
        let is_business = |unit: &Self| {
            matches!(
                unit.kind,
                Kind::Shop | Kind::Office | Kind::Showroom | Kind::Warehouse
            )
        };
        self.kind == other.kind
            || (self.kind.has_bhk() && other.kind.has_bhk())
            || (is_business(self) && is_business(other))
    }

    /// Longer and longer names, to tell equal ones apart.
    fn names(&self) -> [String; 3] {
        let short = match self.bhk {
            Some(bhk) => format!("{bhk} BHK {}", self.kind.name()),
            None => self.kind.name().to_string(),
        };
        let size = self.size_sqft.map(|size| format!(", {}", size_text(size)));
        let sized = format!("{short}{}", size.unwrap_or_default());
        let priced = format!("{sized}, {}", self.price());
        [short, sized, priced]
    }
}

/// Gives each unit type of one project its label: the shortest one that no other has.
pub fn name_units(units: &mut [Unit]) {
    let names: Vec<[String; 3]> = units.iter().map(Unit::names).collect();
    for (i, unit) in units.iter_mut().enumerate() {
        let is_unique = |level: &usize| {
            let same = names.iter().filter(|n| n[*level] == names[i][*level]);
            same.count() == 1
        };
        unit.label = match (0..3).find(is_unique) {
            Some(level) => names[i][level].clone(),
            None => format!("{} (no. {})", names[i][2], unit.id),
        };
    }
}

impl Project {
    /// An empty one. Everything except the name is unknown.
    pub fn new(name: &str) -> Self {
        Self {
            id: 0, // the database gives the real one
            name: name.to_string(),
            kind: ProjectType::Other,
            area: String::new(),
            city: None,
            address: None,
            stage: None,
            possession_date: None,
            rera: None,
            description: None,
            amenities: vec![],
            active: true,
            demo: false,
            units: vec![],
        }
    }

    /// The unit types that can be sold now.
    pub fn available(&self) -> impl Iterator<Item = &Unit> {
        let units = self.units.iter();
        units.filter(|unit| self.active && unit.is_available())
    }

    pub fn is_available(&self) -> bool {
        self.available().next().is_some()
    }

    /// The same project with only these unit types, the cheapest first.
    fn with(&self, fits: impl Fn(&Unit) -> bool) -> Option<Self> {
        let mut units: Vec<Unit> = self.available().filter(|u| fits(u)).cloned().collect();
        units.sort_by_key(|unit| (unit.price_from, unit.id));
        (!units.is_empty()).then(|| Self {
            units,
            ..self.clone()
        })
    }

    pub fn only_available(&self) -> Option<Self> {
        self.with(|_| true)
    }

    fn is_in(&self, area: &str) -> bool {
        same(&self.area, area) || self.city.as_ref().is_some_and(|city| same(city, area))
    }

    /// The unit types that `text` can mean: "2 BHK Flat", "2bhk flats" or "shop".
    pub fn find_units(&self, text: &str) -> Vec<&Unit> {
        if let Some(unit) = self.units.iter().find(|unit| same(&unit.label, text)) {
            return vec![unit];
        }
        let wanted = words(text);
        let fits = |unit: &&Unit| {
            // Without the price: "2" is not in "from ₹1.2 crore".
            let [_, name, _] = unit.names();
            let label = words(&name);
            !wanted.is_empty() && wanted.iter().all(|word| label.contains(word))
        };
        self.units.iter().filter(fits).collect()
    }
}

/// "2BHK flats" becomes ["2", "bhk", "flat"].
fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace("bhk", " bhk ").replace(',', "");
    let words = text.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|word| !word.is_empty())
        .map(|word| word.strip_suffix('s').unwrap_or(word).to_string())
        .collect()
}

/// What buyers and the AI may know: nothing that is Hidden, and how many units are left
/// only if the owner wants that. Every path to a buyer must go through this.
pub fn for_buyers(mut projects: Vec<Project>, show_units_left: bool) -> Vec<Project> {
    projects.retain_mut(|project| {
        project
            .units
            .retain(|unit| unit.status != Availability::Hidden);
        for unit in &mut project.units {
            unit.units_left = unit
                .units_left
                .filter(|_| show_units_left && unit.status == Availability::Available);
        }
        project.active && !project.units.is_empty()
    });
    projects
}

/// The project with this name, in any letter case.
pub fn by_name<'a>(projects: &'a [Project], name: &str) -> Option<&'a Project> {
    projects.iter().find(|project| same(&project.name, name))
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

/// The value of one custom field for one unit type.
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
    fn fits(&self, project: &Project, unit: &Unit) -> bool {
        project.is_in(&self.area)
            && unit.price_from <= self.max_price
            && self.kind.is_none_or(|kind| unit.kind == kind)
            && self.bhk.is_none_or(|bhk| unit.bhk == Some(bhk))
            // A missing detail is not a match: we can't promise it.
            && self.features.iter().all(|wish| wish.is_met_by(project, unit))
    }

    /// Every project with a match, each with only its matching unit types. The cheapest
    /// first.
    pub fn matches(&self, projects: &[Project]) -> Vec<Project> {
        grouped(projects, |project, unit| self.fits(project, unit))
    }

    /// Up to three projects to offer when nothing matches, each with its closest unit
    /// type. Another type, more than 15% over the budget or another BHK is only used if
    /// there is nothing better, in that order. `fields` are the builder's own fields.
    pub fn closest(&self, projects: &[Project], fields: &[CustomField]) -> Vec<Closest> {
        let limit = self.max_price + self.max_price * 15 / 100;
        let compromise = |unit: &Unit| {
            (
                self.is_other_type(unit),
                unit.price_from > limit,
                self.is_other_bhk(unit),
            )
        };
        let mut found: Vec<(&Project, &Unit)> = projects
            .iter()
            .flat_map(|project| project.available().map(move |unit| (project, unit)))
            .collect();
        let Some(smallest) = found.iter().map(|(_, unit)| compromise(unit)).min() else {
            return vec![];
        };
        found.retain(|(_, unit)| compromise(unit) == smallest);
        found.sort_by_key(|(project, unit)| {
            let unmet = self.features.iter();
            let unmet = unmet.filter(|wish| !wish.is_met_by(project, unit));
            (
                self.bhk.unwrap_or(0).abs_diff(unit.bhk.unwrap_or(0)),
                !project.is_in(&self.area),
                unit.price_from.saturating_sub(self.max_price),
                unmet.count(),
                unit.price_from.abs_diff(self.max_price),
            )
        });
        let mut closest: Vec<Closest> = vec![];
        for (project, unit) in found {
            if closest.len() < 3 && closest.iter().all(|c| c.project.id != project.id) {
                closest.push(Closest {
                    differences: self.differences(project, unit, fields),
                    project: Project {
                        units: vec![unit.clone()],
                        ..project.clone()
                    },
                });
            }
        }
        closest
    }

    /// Without a type, a buyer who gave a BHK wants a home.
    fn is_other_type(&self, unit: &Unit) -> bool {
        match self.kind {
            Some(kind) => unit.kind != kind,
            None => !unit.kind.has_bhk(),
        }
    }

    fn is_other_bhk(&self, unit: &Unit) -> bool {
        self.bhk.is_some() && unit.bhk != self.bhk
    }

    /// Everything about `unit` that is not what the buyer asked for.
    fn differences(&self, project: &Project, unit: &Unit, fields: &[CustomField]) -> Vec<String> {
        let mut texts = vec![];
        let other_type = self.is_other_type(unit);
        if other_type {
            let wanted = self.kind.map_or("a home", |kind| kind.name());
            texts.push(format!("{}, not {wanted}", unit.kind.name()));
        }
        // A shop has no BHK, so its type says enough.
        let other_bhk = self.is_other_bhk(unit) && (unit.kind.has_bhk() || !other_type);
        if let Some(wanted) = self.bhk.filter(|_| other_bhk) {
            texts.push(match unit.bhk {
                Some(bhk) => format!("{bhk} BHK, not {wanted} BHK"),
                None => "BHK not known".to_string(),
            });
        }
        // Without the wanted area, because that is the AI's text.
        if !project.is_in(&self.area) {
            texts.push(format!("In another area: {}", project.area));
        }
        if unit.price_from > self.max_price {
            let above = price_text(unit.price_from - self.max_price);
            texts.push(format!("Starts {above} above your budget"));
        }
        for wish in &self.features {
            if wish.is_met_by(project, unit) {
                continue;
            }
            let value = unit.features.iter().find(|f| f.field.id == wish.field_id);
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

/// The projects that have available unit types that fit, each with only those.
fn grouped(projects: &[Project], fits: impl Fn(&Project, &Unit) -> bool) -> Vec<Project> {
    let mut found: Vec<Project> = projects
        .iter()
        .filter_map(|project| project.with(|unit| fits(project, unit)))
        .collect();
    found.sort_by_key(|project| (project.units[0].price_from, project.id));
    found
}

/// A project with its closest unit type, which is not an exact match.
#[derive(Debug, PartialEq)]
pub struct Closest {
    pub project: Project,
    /// For the buyer, such as "In another area: Wakad". Never empty.
    pub differences: Vec<String>,
}

impl FeatureWish {
    fn is_met_by(&self, project: &Project, unit: &Unit) -> bool {
        // A gym can be a feature of the unit type or an amenity of the whole project.
        if let Wish::List(wanted) = &self.wish
            && wanted
                .iter()
                .all(|w| project.amenities.iter().any(|a| same(a, w)))
        {
            return true;
        }
        let mut features = unit.features.iter();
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

/// What to offer instead of something that is sold out.
pub struct Similar {
    /// The same project with other unit types that are available. Offered first.
    pub same_project: Option<Project>,
    pub others: Vec<Project>,
    /// True if nothing in other projects has the same BHK, so these have another one.
    pub different_bhk: bool,
}

/// Other unit types of the same project, and up to three other projects with the same
/// type: the same area first, then the closest price. Another BHK only counts if nothing
/// with the same BHK fits. Without a budget from the buyer they may cost up to a quarter
/// more than the sold one.
pub fn similar(sold_in: &Project, sold: &Unit, all: &[Project], budget: Option<u64>) -> Similar {
    let max_price = budget.unwrap_or(sold.price_from + sold.price_from / 4);
    let fits = |project: &Project, unit: &Unit| {
        project.id != sold_in.id && unit.kind == sold.kind && unit.price_from <= max_price
    };
    let mut others = grouped(all, |project, unit| {
        fits(project, unit) && unit.bhk == sold.bhk
    });
    let mut different_bhk = false;
    if others.is_empty() {
        others = grouped(all, fits);
        different_bhk = !others.is_empty();
    }
    others.sort_by_key(|project| {
        let prices = project.units.iter().map(|unit| unit.price_from);
        let closest = prices.map(|price| price.abs_diff(sold.price_from)).min();
        (!same(&project.area, &sold_in.area), closest)
    });
    others.truncate(3);
    Similar {
        same_project: sold_in.with(|unit| unit.is_like(sold)),
        others,
        different_bhk,
    }
}

/// Compares names in any letter case.
pub fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

// Fake data for the database seed.

/// The custom fields of the fake projects: name, type and if it is searchable.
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
    let mut project = project;
    project.possession_date = possession.parse().ok();
    project.units[0].size_sqft = Some(size);
    project.units[0].features = features;
    project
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

/// A project with one unit type.
fn fake(name: &str, kind: Kind, area: &str, bhk: Option<u8>, price_lakh: u64) -> Project {
    let mut project = Project {
        area: area.to_string(),
        units: vec![unit(kind, bhk, None, price_lakh)],
        ..Project::new(name)
    };
    project.kind = ProjectType::of_units(&project.units);
    project
}

fn unit(kind: Kind, bhk: Option<u8>, size_sqft: Option<u32>, price_lakh: u64) -> Unit {
    let mut units = [Unit {
        id: 0, // the database gives the real one
        label: String::new(),
        kind,
        bhk,
        size_sqft,
        price_from: price_lakh * LAKH,
        price_to: None,
        units_left: None,
        status: Availability::Available,
        features: vec![],
    }];
    name_units(&mut units);
    let [unit] = units;
    unit
}

/// Bigger fake projects of the demo-data command, for one of the two fake builders.
pub fn demo_projects(villas: bool) -> Vec<Project> {
    let left = |count, unit| Unit {
        units_left: Some(count),
        ..unit
    };
    let sold_out = |unit| Unit {
        units_left: Some(0),
        status: Availability::SoldOut,
        ..unit
    };
    let project = |name: &str, kind, area: &str, stage, possession: &str, units| Project {
        kind,
        area: area.to_string(),
        city: Some("Pune".to_string()),
        stage: Some(stage),
        possession_date: possession.parse().ok(),
        description: Some("A made-up project to try the app.".to_string()),
        demo: true,
        units,
        ..Project::new(name)
    };
    let amenities = |items: &[&str]| items.iter().map(|item| item.to_string()).collect();
    if villas {
        return vec![
            Project {
                amenities: amenities(&["Clubhouse", "Swimming pool"]),
                ..project(
                    "Demo Forest Villas",
                    ProjectType::Villas,
                    "Bavdhan",
                    Stage::UnderConstruction,
                    "2027-12-31",
                    vec![
                        left(6, unit(Kind::Villa, Some(3), Some(2100), 185)),
                        left(3, unit(Kind::Villa, Some(4), Some(2900), 260)),
                    ],
                )
            },
            project(
                "Demo Meadow Plots",
                ProjectType::Plots,
                "Mulshi",
                Stage::Ready,
                "2026-12-01",
                vec![
                    left(14, unit(Kind::Plot, None, Some(1500), 36)),
                    left(5, unit(Kind::Plot, None, Some(2400), 55)),
                ],
            ),
        ];
    }
    vec![
        Project {
            amenities: amenities(&["Gym", "Lift", "Play area"]),
            ..project(
                "Demo Garden Residency",
                ProjectType::MixedUse,
                "Baner",
                Stage::UnderConstruction,
                "2027-10-31",
                vec![
                    left(12, unit(Kind::Flat, Some(2), Some(1050), 88)),
                    left(4, unit(Kind::Flat, Some(3), Some(1450), 128)),
                    sold_out(unit(Kind::Flat, Some(1), Some(650), 52)),
                    left(3, unit(Kind::Shop, None, Some(400), 70)),
                ],
            )
        },
        Project {
            amenities: amenities(&["Lift", "Cafeteria"]),
            ..project(
                "Demo Business Centre",
                ProjectType::Commercial,
                "Hinjewadi",
                Stage::Ready,
                "2026-11-30",
                vec![
                    left(8, unit(Kind::Office, None, Some(900), 95)),
                    left(2, unit(Kind::Office, None, Some(2200), 230)),
                    left(1, unit(Kind::Showroom, None, Some(1800), 310)),
                ],
            )
        },
        project(
            "Demo Palm Houses",
            ProjectType::IndividualHouses,
            "Wakad",
            Stage::Upcoming,
            "2028-06-30",
            vec![
                left(5, unit(Kind::House, Some(3), Some(1900), 165)),
                left(5, unit(Kind::House, Some(4), Some(2500), 215)),
            ],
        ),
    ]
}

/// What a list of projects is limited to. None means everything.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ListFilter {
    pub kind: Option<Kind>,
    pub area: Option<String>,
    pub bhk: Option<u8>,
}

impl ListFilter {
    /// The projects with fitting unit types, each with only those. The cheapest first.
    pub fn matches(&self, projects: &[Project]) -> Vec<Project> {
        grouped(projects, |project, unit| {
            self.kind.is_none_or(|kind| unit.kind == kind)
                && self.area.as_ref().is_none_or(|area| project.is_in(area))
                && self.bhk.is_none_or(|bhk| unit.bhk == Some(bhk))
        })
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

    fn at_top(kind: Kind, bhk: Option<u8>, lakh: u64) -> Unit {
        Unit {
            id: 0,
            label: String::new(),
            kind,
            bhk,
            size_sqft: None,
            price_from: lakh * LAKH,
            price_to: None,
            units_left: None,
            status: Availability::Available,
            features: vec![],
        }
    }

    /// Flats above shops, and an office building.
    fn mixed() -> Vec<Project> {
        let project = |id, name: &str, area: &str, mut units: Vec<Unit>| {
            for (i, unit) in (1..).zip(&mut units) {
                unit.id = id * 10 + i;
            }
            name_units(&mut units);
            Project {
                id,
                area: area.to_string(),
                units,
                ..Project::new(name)
            }
        };
        vec![
            project(
                1,
                "Town",
                "Baner",
                vec![
                    at_top(Kind::Flat, Some(2), 85),
                    at_top(Kind::Flat, Some(3), 120),
                    at_top(Kind::Shop, None, 60),
                ],
            ),
            project(2, "Square", "Wakad", vec![at_top(Kind::Office, None, 90)]),
            project(3, "Corner", "Baner", vec![at_top(Kind::Shop, None, 70)]),
        ]
    }

    fn names(projects: &[Project]) -> Vec<String> {
        let labels = |p: &Project| p.units.iter().map(|u| u.label.clone()).collect::<Vec<_>>();
        let names = projects.iter();
        names
            .map(|p| format!("{}: {}", p.name, labels(p).join(", ")))
            .collect()
    }

    #[test]
    fn results_are_grouped_by_project_with_only_the_unit_types_that_fit() {
        let all = mixed();
        let search = |kind, bhk, lakh: u64| Search {
            kind,
            area: "baner".to_string(),
            bhk,
            max_price: lakh * LAKH,
            features: vec![],
        };
        let found = search(None, None, 130).matches(&all);
        // The cheapest first, also inside a project.
        assert_eq!(
            names(&found),
            ["Town: Shop, 2 BHK Flat, 3 BHK Flat", "Corner: Shop"]
        );
        let found = search(None, Some(2), 85).matches(&all);
        assert_eq!(names(&found), ["Town: 2 BHK Flat"]);
        let filter = ListFilter {
            kind: Some(Kind::Shop),
            ..ListFilter::default()
        };
        assert_eq!(names(&filter.matches(&all)), ["Town: Shop", "Corner: Shop"]);
        // A city finds every area in it.
        let mut in_city = all.clone();
        in_city[1].city = Some("Pune".to_string());
        let filter = ListFilter {
            area: Some("pune".to_string()),
            ..ListFilter::default()
        };
        assert_eq!(names(&filter.matches(&in_city)), ["Square: Office"]);
    }

    #[test]
    fn unit_types_with_the_same_name_get_longer_ones() {
        let mut units = vec![
            at_top(Kind::Flat, Some(2), 85),
            at_top(Kind::Flat, Some(2), 95),
            at_top(Kind::Flat, Some(3), 95),
            at_top(Kind::Shop, None, 60),
        ];
        units[0].size_sqft = Some(1000);
        units[1].size_sqft = Some(1200);
        name_units(&mut units);
        let labels: Vec<&str> = units.iter().map(|u| u.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "2 BHK Flat, 1,000 sq ft",
                "2 BHK Flat, 1,200 sq ft",
                "3 BHK Flat",
                "Shop"
            ]
        );
    }

    #[test]
    fn buyers_words_find_a_unit_type() {
        let town = &mixed()[0];
        let find = |text| {
            let found = town.find_units(text).into_iter();
            found.map(|u| u.label.clone()).collect::<Vec<_>>()
        };
        assert_eq!(find("2bhk flats"), ["2 BHK Flat"]);
        assert_eq!(find("shops"), ["Shop"]);
        assert_eq!(find("flat").len(), 2);
        assert!(find("office").is_empty());
        assert!(find("").is_empty());
    }

    #[test]
    fn buyers_never_get_hidden_things_or_the_units_left() {
        let mut all = mixed();
        all[0].units[0].units_left = Some(4);
        all[0].units[1].status = Availability::Hidden;
        all[0].units[2].status = Availability::SoldOut;
        all[1].active = false;
        all[2].units[0].status = Availability::Hidden;

        let shown = for_buyers(all.clone(), true);
        assert_eq!(names(&shown), ["Town: 2 BHK Flat, Shop"]);
        assert_eq!(shown[0].units[0].units_left, Some(4));
        assert_eq!(for_buyers(all, false)[0].units[0].units_left, None);
    }

    #[test]
    fn instead_of_something_sold_out_the_same_project_comes_first() {
        let mut all = mixed();
        all[0].units[0].status = Availability::SoldOut;
        let town = all[0].clone();
        let found = similar(&town, &town.units[0], &all, None);
        // Another home, not the shop.
        let here = found.same_project.unwrap();
        assert_eq!(names(&[here]), ["Town: 3 BHK Flat"]);
        assert!(found.others.is_empty());

        all[0].units[2].status = Availability::SoldOut;
        let town = all[0].clone();
        let found = similar(&town, &town.units[2], &all, None);
        assert!(found.same_project.is_none()); // no flats for somebody who wants a shop
        assert_eq!(names(&found.others), ["Corner: Shop"]);
    }

    #[test]
    fn similar_ones_are_available_the_same_type_and_affordable() {
        let mut all = first_fake_projects();
        all.extend(more_fake_projects(&[]));
        for (id, project) in (1..).zip(&mut all) {
            project.id = id;
        }
        all[1].units[0].status = Availability::SoldOut;
        let sold = all[1].clone(); // Demo Sky Towers: Baner, 3 BHK, 125 lakh
        let names = |budget| {
            let found = similar(&sold, &sold.units[0], &all, budget);
            let names: Vec<_> = found.others.into_iter().map(|p| p.name).collect();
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
        for (id, project) in (1..).zip(&mut all) {
            project.id = id;
        }
        let search = |kind, area: &str, bhk, lakh: u64| Search {
            kind,
            area: area.to_string(),
            bhk,
            max_price: lakh * LAKH,
            features: vec![],
        };
        let closest = |search: &Search| -> Vec<String> {
            let found = search.closest(&all, &fields).into_iter();
            found
                .map(|c| format!("{} | {}", c.project.name, c.differences.join(" | ")))
                .collect()
        };

        // The same type and BHK, up to 15% more, and the same area first.
        assert_eq!(
            closest(&search(None, "Baner", Some(2), 80)),
            [
                "Demo Green Heights | Starts ₹5 lakh above your budget",
                "Demo Lake View | In another area: Wakad",
                "Demo Sunrise Homes | In another area: Kharadi | Starts ₹12 lakh above your budget",
            ]
        );
        // No 3 BHK costs up to 103.5 lakh, so another BHK is offered.
        assert_eq!(
            closest(&search(Some(Kind::Flat), "Wakad", Some(3), 90)),
            [
                "Demo Lake View | 2 BHK, not 3 BHK",
                "Demo Green Heights | 2 BHK, not 3 BHK | In another area: Baner",
                "Demo Sunrise Homes | 2 BHK, not 3 BHK | In another area: Kharadi | Starts ₹2 lakh above your budget",
            ]
        );
        // The only villa costs much more, but another type is worse.
        assert_eq!(
            closest(&search(Some(Kind::Villa), "Baner", Some(4), 200)),
            ["Demo Orchard Villa | Starts ₹75 lakh above your budget"]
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
            let unit = &mut project.units[0];
            unit.status = match unit.kind {
                Kind::Plot => Availability::Available,
                Kind::Flat => Availability::SoldOut,
                _ => Availability::Hidden,
            };
        }
        let left = search(None, "Baner", Some(2), 90).closest(&all, &fields);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].differences[0], "Plot, not a home");
        all.retain(|project| project.units[0].kind != Kind::Plot);
        let left = search(None, "Baner", Some(2), 90).closest(&all, &fields);
        assert_eq!(left, []);
    }
}
