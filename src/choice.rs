//! Works out which project and unit type the buyer has chosen, from the chat itself. So the
//! AI can't choose for them: a visit is only proposed for what is left here.

use crate::cards::{Card, UnitLine};
use crate::projects::{Kind, Project, Unit, same};
use crate::store::{ChatMessage, Sender};
use crate::words::{Token, tokens};

/// Words that are in many project names or messages. One of them alone names no project.
const COMMON: [&str; 26] = [
    "demo",
    "project",
    "projects",
    "home",
    "homes",
    "heights",
    "tower",
    "towers",
    "park",
    "view",
    "court",
    "city",
    "town",
    "garden",
    "market",
    "residency",
    "residences",
    "apartment",
    "apartments",
    "plaza",
    "square",
    "centre",
    "center",
    "business",
    "green",
    "land",
];
const MIN_WORD: usize = 4;

/// What the buyer said about the kind of property. Only the newest words count: somebody
/// who now asks for a shop doesn't mean the BHK or area from before.
#[derive(Default)]
struct Hints {
    kinds: Vec<Kind>,
    bhks: Vec<u8>,
    areas: Vec<String>,
    /// Numbers, to compare with the sizes.
    numbers: Vec<u32>,
    complete: bool,
}

impl Hints {
    fn add(&mut self, text: &[Token], all: &[Project]) {
        if self.complete {
            return;
        }
        let kinds = kinds_in(text);
        self.complete = !kinds.is_empty();
        fn newest<T>(old: &mut Vec<T>, new: Vec<T>) {
            if old.is_empty() {
                *old = new;
            }
        }
        newest(&mut self.kinds, kinds);
        newest(&mut self.bhks, bhks_in(text));
        newest(&mut self.areas, areas_in(text, all));
        newest(
            &mut self.numbers,
            text.iter().filter_map(Token::number).collect(),
        );
    }

    fn fit(&self, unit: &Unit) -> bool {
        let kind = self.kinds.is_empty() || self.kinds.contains(&unit.kind);
        let bhk = match unit.bhk {
            Some(bhk) => self.bhks.is_empty() || self.bhks.contains(&bhk),
            // "2 BHK or a shop" can mean the shop, but "2 BHK" alone can't.
            None => self.bhks.is_empty() || !self.kinds.is_empty(),
        };
        kind && bhk
    }

    fn fit_project(&self, project: &Project) -> bool {
        let is_there = |area: &String| {
            same(area, &project.area) || project.city.as_ref().is_some_and(|city| same(area, city))
        };
        (self.areas.is_empty() || self.areas.iter().any(is_there))
            && project.available().any(|unit| self.fit(unit))
    }
}

/// The available projects that the buyer can mean. They have chosen if there is only one.
/// `messages` has the newest last, with the message that is being answered.
pub fn projects<'a>(
    messages: &[ChatMessage],
    all: &'a [Project],
    ad_project: Option<&str>,
) -> Vec<&'a Project> {
    let mut hints = Hints::default();
    let mut place = None;
    let mut possible: Vec<&Project> = vec![];
    for ChatMessage { message, .. } in messages.iter().rev() {
        let text = tokens(&message.text);
        let is_buyer = message.sender == Sender::Buyer;
        let (named, rest) = names_in(&text, all, is_buyer);
        if is_buyer {
            hints.add(&rest, all);
            place = place.or(place_in(&text));
            possible = named;
        } else {
            let shown = message.cards.iter().filter_map(card_project);
            possible = all_named(shown, all);
            for project in named {
                if !possible.iter().any(|p| p.id == project.id) {
                    possible.push(project);
                }
            }
        }
        if !possible.is_empty() {
            break;
        }
    }
    if possible.is_empty() {
        // The card of an ad is on the page before the first message.
        possible = all_named(ad_project.into_iter(), all);
    }
    if let (Some(place), true) = (place, possible.len() > 1) {
        let chosen = match place {
            Place::Last => possible.last(),
            Place::Number(n) => possible.get(n),
        };
        possible = chosen.into_iter().copied().collect();
    }

    let fits = |projects: Vec<&'a Project>| -> Vec<&'a Project> {
        let fits = projects.into_iter().filter(|p| hints.fit_project(p));
        fits.collect()
    };
    let found = fits(possible);
    // They have moved on to something else.
    if found.is_empty() {
        fits(all.iter().collect())
    } else {
        found
    }
}

/// The same for the unit types of the chosen project.
pub fn units<'a>(messages: &[ChatMessage], project: &'a Project, all: &[Project]) -> Vec<&'a Unit> {
    let available: Vec<&Unit> = project.available().collect();
    let mut hints = Hints::default();
    let mut possible = vec![];
    for ChatMessage { message, .. } in messages.iter().rev() {
        let text = tokens(&message.text);
        let is_buyer = message.sender == Sender::Buyer;
        let (named, rest) = names_in(&text, all, is_buyer);
        if is_buyer {
            hints.add(&rest, all);
            continue;
        }
        let mut shown = vec![];
        for card in &message.cards {
            match card {
                Card::Project {
                    name, units, more, ..
                } if same(name, &project.name) && *more == 0 => {
                    // The features on a card depend on the search, so they are not compared.
                    let on_card = |unit: &&&Unit| {
                        let line = UnitLine::new(unit, &[]);
                        units.iter().any(|shown| {
                            (&shown.name, &shown.size, &shown.price)
                                == (&line.name, &line.size, &line.price)
                        })
                    };
                    shown.extend(available.iter().filter(on_card));
                }
                Card::PendingVisit {
                    project_name,
                    unit: Some(label),
                    ..
                } if same(project_name, &project.name) => {
                    shown.extend(available.iter().filter(|unit| same(&unit.label, label)));
                }
                _ => {}
            }
        }
        // A question such as: Do you mean the 2 BHK Flat?
        let is_about_it = named.is_empty() || named.iter().any(|p| p.id == project.id);
        if shown.is_empty() && is_about_it {
            let mut asked = Hints::default();
            asked.add(&rest, all);
            if !asked.kinds.is_empty() || !asked.bhks.is_empty() {
                shown = by_size(available.iter().copied().filter(|u| asked.fit(u)), &asked);
            }
        }
        if !shown.is_empty() {
            possible = shown;
            break;
        }
    }
    let fits = |units: &[&'a Unit]| by_size(units.iter().copied().filter(|u| hints.fit(u)), &hints);
    [fits(&possible), fits(&available), available.clone()]
        .into_iter()
        .find(|found| !found.is_empty())
        .unwrap_or_default()
}

/// If a size was named, only the unit types with that size.
fn by_size<'a>(units: impl Iterator<Item = &'a Unit>, hints: &Hints) -> Vec<&'a Unit> {
    let units: Vec<&Unit> = units.collect();
    let has_size = |unit: &&Unit| unit.size_sqft.is_some_and(|s| hints.numbers.contains(&s));
    let sized: Vec<&Unit> = units.iter().copied().filter(has_size).collect();
    if sized.is_empty() { units } else { sized }
}

fn card_project(card: &Card) -> Option<&str> {
    match card {
        Card::PendingVisit { project_name, .. } => Some(project_name),
        card => card.project_name(),
    }
}

fn all_named<'a, 'b>(names: impl Iterator<Item = &'b str>, all: &'a [Project]) -> Vec<&'a Project> {
    names
        .filter_map(|name| all.iter().find(|project| same(&project.name, name)))
        .collect()
}

/// The projects named in a text, in that order, and the text without their names. Buyers
/// often write only a part, such as "Lake View" for "Demo Lake View".
fn names_in<'a>(
    text: &[Token],
    all: &'a [Project],
    is_buyer: bool,
) -> (Vec<&'a Project>, Vec<Token>) {
    let names: Vec<Vec<Token>> = all.iter().map(|project| tokens(&project.name)).collect();
    // The longest part of each name that is in the text: where it starts and its length.
    let mut found: Vec<(usize, usize, &Project)> = vec![];
    for (project, name) in all.iter().zip(&names) {
        let best = (0..text.len())
            .flat_map(|start| (0..name.len()).map(move |from| (start, from)))
            .map(|(start, from)| {
                let pairs = text[start..].iter().zip(&name[from..]);
                (pairs.take_while(|(a, b)| a == b).count(), start)
            })
            .max_by_key(|(length, start)| (*length, std::cmp::Reverse(*start)));
        let Some((length, start)) = best.filter(|(length, _)| *length > 0) else {
            continue;
        };
        let part = &text[start..start + length];
        let is_special = |token: &Token| {
            let word = token.word();
            word.chars().count() >= MIN_WORD
                && !COMMON.contains(&word)
                && kinds_in(std::slice::from_ref(token)).is_empty()
        };
        let in_other_names = || {
            let others = names.iter().filter(|other| *other != name);
            others.into_iter().any(|other| contains(other, part))
        };
        let is_area = !areas_in(part, all).is_empty();
        let is_name = length == name.len()
            || (length >= 2 && part.iter().any(|t| t.word() != "demo" && t.word() != ""))
            || (is_buyer && length == 1 && is_special(&part[0]) && !in_other_names() && !is_area);
        if is_name {
            found.push((start, length, project));
        }
    }
    // "Green Heights Two" doesn't also mean "Green Heights".
    let spans: Vec<(usize, usize)> = found.iter().map(|(s, l, _)| (*s, *l)).collect();
    found.retain(|(start, length, _)| {
        !spans
            .iter()
            .any(|(s, l)| l > length && s <= start && start + length <= s + l)
    });
    found.sort_by_key(|(start, ..)| *start);
    let is_name = |i: usize| spans.iter().any(|(s, l)| (*s..s + l).contains(&i));
    let rest = (0..text.len()).filter(|i| !is_name(*i));
    (
        found.iter().map(|(.., project)| *project).collect(),
        rest.map(|i| text[i].clone()).collect(),
    )
}

fn contains(text: &[Token], part: &[Token]) -> bool {
    !part.is_empty() && text.windows(part.len()).any(|window| window == part)
}

/// The types of property named in a buyer's message.
pub fn kinds_said(text: &str) -> Vec<Kind> {
    kinds_in(&tokens(text))
}

fn kinds_in(text: &[Token]) -> Vec<Kind> {
    let mut found = vec![];
    for (i, token) in text.iter().enumerate() {
        let before = i.checked_sub(1).map_or("", |i| text[i].word());
        let kind = match token.word() {
            "flat" | "flats" | "apartment" | "apartments" | "फ्लैट" => Kind::Flat,
            "house" | "houses" if matches!(before, "row") => Kind::RowHouse,
            "house" | "houses" if matches!(before, "ware") => Kind::Warehouse,
            "rowhouse" | "rowhouses" => Kind::RowHouse,
            "house" | "houses" | "bungalow" | "bungalows" | "makan" | "makaan" | "मकान" => {
                Kind::House
            }
            "villa" | "villas" | "विला" => Kind::Villa,
            "plot" | "plots" | "प्लॉट" => Kind::Plot,
            "shop" | "shops" | "dukan" | "dukaan" | "दुकान" => Kind::Shop,
            "office" | "offices" | "ऑफिस" => Kind::Office,
            "showroom" | "showrooms" | "शोरूम" => Kind::Showroom,
            "warehouse" | "warehouses" | "godown" | "godowns" | "गोदाम" => {
                Kind::Warehouse
            }
            _ => continue,
        };
        if !found.contains(&kind) {
            found.push(kind);
        }
    }
    found
}

/// "2 BHK" and "2 or 3 bedrooms".
fn bhks_in(text: &[Token]) -> Vec<u8> {
    let is_bhk = |i: usize| {
        let word = text.get(i).map_or("", Token::word);
        matches!(
            word,
            "bhk" | "bhks" | "bed" | "bedroom" | "bedrooms" | "बीएचके"
        )
    };
    let mut found = vec![];
    for (i, token) in text.iter().enumerate() {
        let Some(number) = token.number().and_then(|n| u8::try_from(n).ok()) else {
            continue;
        };
        let joined = text.get(i + 1).is_some_and(|next| {
            matches!(next.word(), "or" | "and" | "ya") || matches!(next, Token::Sign('-'))
        });
        if is_bhk(i + 1) || (joined && is_bhk(i + 3)) {
            found.push(number);
        }
    }
    found
}

fn areas_in(text: &[Token], all: &[Project]) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    let areas = all.iter().flat_map(|p| [Some(&p.area), p.city.as_ref()]);
    for area in areas.flatten() {
        if contains(text, &tokens(area)) && !found.contains(area) {
            found.push(area.clone());
        }
    }
    found
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    Number(usize),
    Last,
}

/// "the second one" or "dusra wala", after several were shown.
fn place_in(text: &[Token]) -> Option<Place> {
    text.iter().enumerate().find_map(|(i, token)| {
        let next = text.get(i + 1).map_or("", Token::word);
        let (place, used) = match (token.word(), token.number(), next) {
            ("first" | "pehla" | "pehli" | "pehle" | "पहला", ..) => (Place::Number(0), 1),
            ("second" | "dusra" | "dusri" | "doosra" | "दूसरा", ..) => {
                (Place::Number(1), 1)
            }
            ("third" | "teesra" | "teesri" | "तीसरा", ..) => (Place::Number(2), 1),
            ("last" | "aakhri" | "आखिरी", ..) => (Place::Last, 1),
            (_, Some(1), "st") => (Place::Number(0), 2),
            (_, Some(2), "nd") => (Place::Number(1), 2),
            (_, Some(3), "rd") => (Place::Number(2), 2),
            _ => return None,
        };
        let after = text.get(i + used).map_or("", Token::word);
        let is_choice = matches!(
            after,
            "one" | "option" | "project" | "property" | "wala" | "wali" | "vala" | "वाला"
        );
        (is_choice || text.len() <= used + 1).then_some(place)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{Availability, ProjectType, name_units};
    use crate::store::NewMessage;

    fn unit(id: u32, kind: Kind, bhk: Option<u8>, size: u32) -> Unit {
        Unit {
            id,
            label: String::new(),
            kind,
            bhk,
            size_sqft: Some(size),
            price_from: 6_000_000,
            price_to: None,
            units_left: None,
            status: Availability::Available,
            features: vec![],
        }
    }

    fn project(id: u32, name: &str, area: &str, mut units: Vec<Unit>) -> Project {
        name_units(&mut units);
        Project {
            id,
            area: area.to_string(),
            kind: ProjectType::MixedUse,
            units,
            ..Project::new(name)
        }
    }

    fn all() -> Vec<Project> {
        let two = unit(1, Kind::Flat, Some(2), 900);
        let big = unit(2, Kind::Flat, Some(2), 1100);
        let shop = |id| unit(id, Kind::Shop, None, 300);
        vec![
            project(1, "Demo Fake Town", "Kothrud", vec![two, big, shop(3)]),
            project(2, "Demo Market Shop", "Hinjewadi", vec![shop(4)]),
            project(
                3,
                "Demo Lake View",
                "Wakad",
                vec![unit(5, Kind::Flat, Some(2), 950)],
            ),
            project(
                4,
                "Demo Orchard Villa",
                "Baner",
                vec![unit(6, Kind::Villa, Some(4), 3000)],
            ),
        ]
    }

    /// Messages from the oldest to the newest. "AI:" starts one of the AI's, and names
    /// after a | are the projects on its cards.
    fn chat(texts: &[&str]) -> Vec<ChatMessage> {
        let all = all();
        let message = |(id, text): (u32, &&str)| {
            let (text, cards) = text.split_once('|').unwrap_or((text, ""));
            let (sender, text) = match text.strip_prefix("AI:") {
                Some(text) => (Sender::Ai, text),
                None => (Sender::Buyer, text),
            };
            let cards = cards.split(',').filter(|name| !name.is_empty());
            let cards = all_named(cards, &all);
            ChatMessage {
                id,
                message: NewMessage {
                    sender,
                    text: text.to_string(),
                    sent_at: "2026-12-22T14:30:00".parse().unwrap(),
                    client_id: None,
                    reply_to: None,
                    cards: cards.iter().map(|p| Card::project(p, &[])).collect(),
                },
            }
        };
        (1..).zip(texts).map(message).collect()
    }

    fn chosen(texts: &[&str]) -> Vec<u32> {
        let all = all();
        let found = projects(&chat(texts), &all, None);
        found.iter().map(|project| project.id).collect()
    }

    #[test]
    fn a_type_that_fits_two_projects_is_no_choice() {
        let ask = "Then book a visit to a shop with Shop Buyer, 9876522222";
        assert_eq!(chosen(&[ask]), [1, 2]);
        // Also if one project without shops was shown before, or a search was about flats.
        assert_eq!(chosen(&["AI:Here.|Demo Lake View", ask]), [1, 2]);
        assert_eq!(chosen(&["2 BHK in Hinjewadi", "AI:None.", ask]), [1, 2]);
        assert_eq!(chosen(&["I want a visit"]), [1, 2, 3, 4]);
    }

    #[test]
    fn buyers_choose_in_many_ways() {
        let two = "AI:We have two.|Demo Fake Town,Demo Market Shop";
        for (texts, id) in [
            (&["Visit to Demo Lake View"][..], 3),
            (&["lake view please"], 3),
            (&["Book the orchard one"], 4),
            (&["a shop in Hinjewadi"], 2),
            (&["book a villa visit"], 4), // the only one
            (&["AI:Here.|Demo Lake View", "Book this one"], 3),
            (&["AI:Lake View has parking.", "ok, tomorrow at 4"], 3),
            (&[two, "the second one"], 2),
            (&[two, "2nd one"], 2),
            (&[two, "The one in Kothrud"], 1),
            (&[two, "Fake Town", "AI:Your name?", "Asha, 9800000000"], 1),
            (&[two, "Hm", "AI:Do you mean Demo Market Shop?", "Yes"], 2),
        ] {
            assert_eq!(chosen(texts), [id], "{texts:?}");
        }
        assert_eq!(chosen(&[two, "book this"]), [1, 2]);
        assert_eq!(chosen(&[two, "book a shop for tomorrow at 2"]), [1, 2]);
        // Named once, but then several others were shown.
        assert_eq!(chosen(&["Tell me about Lake View", two, "book it"]), [1, 2]);
        assert_eq!(chosen(&["Lake View or Fake Town"]), [3, 1]);
    }

    #[test]
    fn the_project_of_the_ad_was_already_shown() {
        let all = all();
        let ad = Some("Demo Lake View");
        let found = projects(&chat(&["Book a visit to this project"]), &all, ad);
        assert_eq!(found[0].id, 3);
        assert_eq!(found.len(), 1);
        assert_eq!(projects(&chat(&["Book a shop"]), &all, ad).len(), 2);
    }

    #[test]
    fn the_unit_type_is_chosen_too() {
        let all = all();
        let ids = |texts: &[&str]| -> Vec<u32> {
            let found = units(&chat(texts), &all[0], &all);
            found.iter().map(|unit| unit.id).collect()
        };
        assert_eq!(ids(&["Visit Fake Town"]), [1, 2, 3]);
        assert_eq!(ids(&["The shop in Fake Town"]), [3]);
        assert_eq!(ids(&["2 BHK in Fake Town"]), [1, 2]);
        assert_eq!(ids(&["2 BHK in Fake Town", "the 1,100 sq ft one"]), [2]);
        let ask = "AI:Do you mean the 2 BHK Flat with 900 sq ft?";
        assert_eq!(ids(&["Fake Town", ask, "Yes"]), [1]);
        assert_eq!(ids(&["Fake Town", ask, "No, the shop"]), [3]);
    }

    #[test]
    fn types_are_understood_in_the_buyers_words() {
        for (text, kind) in [
            ("I want an individual house", Kind::House),
            ("I need an office", Kind::Office),
            ("row house?", Kind::RowHouse),
            ("dukaan chahiye", Kind::Shop),
            ("any godown", Kind::Warehouse),
        ] {
            assert_eq!(kinds_said(text), [kind], "{text}");
        }
        assert!(kinds_said("What do you have?").is_empty());
    }
}
