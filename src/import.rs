//! Reads projects and unit types from a CSV file. Nothing here saves anything: it only
//! says what would be saved, or what is wrong and on which line.

use crate::campaigns::csv_cell;
use crate::features_page::inputs;
use crate::form;
use crate::projects::{Availability, CustomField, FieldKind, Project, by_name, name_units, same};
use crate::projects_page::ProjectForm;
use crate::tools::one_line;
use crate::units_page::UnitForm;

pub const MAX_ROWS: usize = 500;
const MAX_ERRORS: usize = 50;
/// The heading of a custom feature is this and its name.
const FEATURE: &str = "Feature: ";

/// The headings, and if a file must have them.
const COLUMNS: [(&str, bool); 17] = [
    ("Project", true),
    ("Project type", true),
    ("Area", true),
    ("City", false),
    ("Address", false),
    ("Project status", false),
    ("Possession date", false),
    ("RERA number", false),
    ("Description", false),
    ("Amenities", false),
    ("Unit type", true),
    ("BHK", false),
    ("Size sq ft", false),
    ("Price from (lakh)", true),
    ("Price to (lakh)", false),
    ("Units left", false),
    ("Unit status", false),
];

/// "Price from (lakh)" and "price_from_lakh" are the same heading.
fn simple(heading: &str) -> String {
    let letters = heading.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Excel in India writes dates as 31-12-2027 or 31/12/2027.
fn date_text(text: &str) -> String {
    let date = ["%d-%m-%Y", "%d/%m/%Y"]
        .iter()
        .filter(|_| text.len() == 10 || text.len() <= 10 && !text.starts_with("20"))
        .find_map(|format| chrono::NaiveDate::parse_from_str(text, format).ok());
    match (form::date(text), date) {
        (None, Some(date)) => date.to_string(),
        _ => text.to_string(),
    }
}

/// What the file adds. A project with an id exists already and only gets the unit types.
/// The Err has one text for each problem.
pub fn read(
    text: &str,
    existing: &[Project],
    fields: &[CustomField],
) -> Result<Vec<Project>, Vec<String>> {
    // Browsers send \r\n, and then the csv crate counts the lines wrong.
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let one = |message: String| Err(vec![message]);
    if text.trim().is_empty() {
        return one("The file is empty.".to_string());
    }
    if text.contains('\u{fffd}') {
        return one("Some letters can't be read. Please save the file as CSV UTF-8.".to_string());
    }
    let first = text.lines().next().unwrap_or_default();
    let by_semicolon = first.contains(';') && !first.contains(',');
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(if by_semicolon { b';' } else { b',' })
        .from_reader(text.as_bytes());
    let mut records = vec![];
    for record in reader.records() {
        let Ok(record) = record else {
            return one("This is not a CSV file that can be read.".to_string());
        };
        let line = record.position().map_or(0, |position| position.line());
        if record.iter().any(|cell| !cell.trim().is_empty()) {
            records.push((line, record));
        }
    }
    let mut records = records.into_iter();
    let Some((_, headings)) = records.next() else {
        return one("The file is empty.".to_string());
    };

    // Which column has which heading. The Err is the mistakes in the first line.
    let headings: Vec<String> = headings.iter().map(simple).collect();
    let find = |name: &str| headings.iter().position(|heading| *heading == simple(name));
    let mut errors = vec![];
    let active: Vec<&CustomField> = fields.iter().filter(|field| field.active).collect();
    let feature_heading = |field: &CustomField| format!("{FEATURE}{}", field.name);
    let known: Vec<String> = COLUMNS
        .iter()
        .map(|(name, _)| simple(name))
        .chain(active.iter().map(|field| simple(&feature_heading(field))))
        .collect();
    for (name, needed) in COLUMNS {
        if needed && find(name).is_none() {
            errors.push(format!("The first line needs the heading \"{name}\"."));
        }
    }
    for (i, heading) in headings.iter().enumerate() {
        if heading.is_empty() {
            continue; // an empty column at the end is common
        }
        if !known.contains(heading) {
            errors.push(format!(
                "Column {} has a heading that is not in the sample file.",
                i + 1
            ));
        } else if headings[..i].contains(heading) {
            errors.push(format!(
                "Column {} has the same heading as an earlier one.",
                i + 1
            ));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let mut found: Vec<Project> = vec![];
    // The line that a new project was first on, and what it said.
    let mut firsts: Vec<(u64, ProjectForm)> = vec![];
    let mut rows = 0;
    for (line, record) in records {
        rows += 1;
        if rows > MAX_ROWS {
            errors.push(format!(
                "There can be at most {MAX_ROWS} lines in one file."
            ));
            break;
        }
        let cell = |name: &str| {
            let cell = find(name).and_then(|i| record.get(i));
            one_line(cell.unwrap_or_default())
        };
        let mut wrong = |message: String| errors.push(format!("Line {line}: {message}"));
        if record.len() > headings.len()
            && record
                .iter()
                .skip(headings.len())
                .any(|c| !c.trim().is_empty())
        {
            wrong(
                "It has more cells than headings. A text with a comma needs quotes around it."
                    .to_string(),
            );
            continue;
        }
        let details = ProjectForm {
            name: cell("Project"),
            kind: cell("Project type"),
            area: cell("Area"),
            city: cell("City"),
            address: cell("Address"),
            stage: cell("Project status"),
            possession_date: date_text(&cell("Possession date")),
            rera: cell("RERA number"),
            description: cell("Description"),
            amenities: cell("Amenities"),
            hidden: false,
        };
        if details.name.is_empty() {
            wrong("Project name is needed.".to_string());
            continue;
        }

        // The project: seen on an earlier line, there already, or new.
        let mut index = found.iter().position(|p| same(&p.name, &details.name));
        if let Some(index) = index {
            if let Some((first, form)) = firsts.iter().find(|(_, f)| same(&f.name, &details.name)) {
                for name in different(form, &details) {
                    wrong(format!(
                        "{name} is not the same as on line {first}, but it is the same project. \
                         Leave it empty or write the same."
                    ));
                }
            }
            debug_assert!(index < found.len());
        } else if let Some(project) = by_name(existing, &details.name) {
            index = Some(found.len());
            found.push(Project {
                units: vec![],
                ..project.clone()
            });
        } else {
            firsts.push((line, details.clone()));
            index = Some(found.len());
            found.push(match details.check() {
                Ok(project) => project,
                Err(messages) => {
                    messages.into_iter().for_each(&mut wrong);
                    // Kept, so that its other lines don't repeat the same mistakes.
                    Project::new(&details.name)
                }
            });
        }
        let Some(project) = index.and_then(|index| found.get_mut(index)) else {
            continue;
        };

        let mut features = inputs(fields, &[]);
        for input in &mut features {
            input.value = cell(&feature_heading(&input.field));
        }
        let status = cell("Unit status");
        let unit = UnitForm {
            kind: cell("Unit type"),
            bhk: cell("BHK"),
            size_sqft: cell("Size sq ft").replace(',', ""),
            price_from: cell("Price from (lakh)"),
            price_to: cell("Price to (lakh)"),
            units_left: cell("Units left"),
            status: match status.is_empty() {
                true => Availability::Available.name().to_string(),
                false => status,
            },
            features,
        };
        let there = by_name(existing, &project.name);
        let others = there.map_or(&[][..], |p| &p.units).iter();
        match unit.check(others.chain(&project.units)) {
            Ok(unit) => project.units.push(unit),
            Err(messages) => messages.into_iter().for_each(&mut wrong),
        }
    }
    if rows == 0 {
        errors.push("The file has headings but no lines below them.".to_string());
    }
    if errors.len() > MAX_ERRORS {
        let more = errors.len() - MAX_ERRORS;
        errors.truncate(MAX_ERRORS);
        errors.push(format!("And {more} more."));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    for project in &mut found {
        name_units(&mut project.units);
    }
    Ok(found)
}

/// Which details on a later line of the same project differ from its first line.
fn different(first: &ProjectForm, later: &ProjectForm) -> Vec<&'static str> {
    [
        ("Project type", &first.kind, &later.kind),
        ("Area", &first.area, &later.area),
        ("City", &first.city, &later.city),
        ("Address", &first.address, &later.address),
        ("Project status", &first.stage, &later.stage),
        (
            "Possession date",
            &first.possession_date,
            &later.possession_date,
        ),
        ("RERA number", &first.rera, &later.rera),
        ("Description", &first.description, &later.description),
        ("Amenities", &first.amenities, &later.amenities),
    ]
    .into_iter()
    .filter(|(_, first, later)| !later.is_empty() && !same(first, later))
    .map(|(name, ..)| name)
    .collect()
}

/// An example file with this builder's own custom features.
pub fn sample(fields: &[CustomField]) -> String {
    let active: Vec<&CustomField> = fields.iter().filter(|field| field.active).collect();
    let headings = COLUMNS.iter().map(|(name, _)| name.to_string());
    let features = active
        .iter()
        .map(|field| format!("{FEATURE}{}", field.name));
    let line = |cells: Vec<String>| {
        let cells: Vec<String> = cells.iter().map(|cell| csv_cell(cell)).collect();
        cells.join(",")
    };
    let example = |cells: [&str; 17], filled: bool| {
        let values = active.iter().map(|field| match field.kind {
            _ if !filled => "",
            FieldKind::Text => "Example",
            FieldKind::Number => "1",
            FieldKind::YesNo => "yes",
            FieldKind::List => "Example one, Example two",
        });
        let cells = cells.into_iter().chain(values);
        line(cells.map(String::from).collect())
    };
    let lines = [
        line(headings.chain(features).collect()),
        example(
            [
                "Fake Green Park",
                "Mixed use",
                "Baner",
                "Pune",
                "1 Example Road",
                "Under construction",
                "2027-12-31",
                "",
                "An example project",
                "Gym, Lift",
                "Flat",
                "2",
                "1050",
                "85",
                "95",
                "12",
                "Available",
            ],
            true,
        ),
        // The details of a project are only needed on its first line.
        example(
            [
                "Fake Green Park",
                "",
                "",
                "",
                "",
                "",
                "",
                "",
                "",
                "",
                "Shop",
                "",
                "400",
                "70",
                "",
                "3",
                "Available",
            ],
            false,
        ),
        example(
            [
                "Fake Hill Plots",
                "Plots",
                "Mulshi",
                "",
                "",
                "Ready",
                "",
                "",
                "",
                "",
                "Plot",
                "",
                "2000",
                "48.5",
                "",
                "",
                "Available",
            ],
            false,
        ),
    ];
    // The mark at the start tells Excel that the letters may be Hindi.
    format!("\u{feff}{}\r\n", lines.join("\r\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::Kind;

    const HEAD: &str = "Project,Project type,Area,Unit type,BHK,Price from (lakh),Units left\n";

    fn errors(lines: &str) -> Vec<String> {
        read(&format!("{HEAD}{lines}"), &[], &[]).unwrap_err()
    }

    #[test]
    fn the_sample_file_can_be_read() {
        let field = |id, name: &str, kind| CustomField {
            id,
            name: name.to_string(),
            kind,
            searchable: true,
            active: true,
        };
        let fields = [
            field(1, "Amenities", FieldKind::List), // not the same as the project's amenities
            field(2, "Parking, covered", FieldKind::Number),
            field(3, "Garden", FieldKind::YesNo),
        ];
        let found = read(&sample(&fields), &[], &fields).unwrap();

        assert_eq!(found.len(), 2);
        let park = &found[0];
        assert_eq!(park.amenities, ["Gym", "Lift"]);
        let labels: Vec<&str> = park.units.iter().map(|u| u.label.as_str()).collect();
        assert_eq!(labels, ["2 BHK Flat", "Shop"]);
        assert_eq!(park.units[0].features.len(), 3);
        assert_eq!(found[1].units[0].kind, Kind::Plot);
        assert_eq!(found[1].units[0].price_from, 4_850_000);
        assert_eq!(found[1].units[0].units_left, None);
    }

    #[test]
    fn mistakes_name_their_line() {
        let found = errors(
            "Good,Apartment,Baner,Flat,2,85,\n\
             Bad,Castle,,Flat,2,cheap,x\n\
             \"Good\",,Wakad,Shop,2,85,1\n\
             good,,,flat,2,85,4\n\
             ,Apartment,Baner,Flat,2,85,\n\
             Good,,,Office,,85,1,extra",
        );
        let has = |line: &str, text: &str| {
            let mut found = found.iter().filter(|error| error.starts_with(line));
            assert!(found.any(|e| e.contains(text)), "{line} {text}: {found:?}");
        };
        has("Line 3:", "Choose a project type");
        has("Line 3:", "Area is needed");
        has("Line 3:", "Price from must be in lakh");
        has("Line 3:", "Units left must be");
        has("Line 4:", "Area is not the same as on line 2");
        has("Line 4:", "Shop has no BHK");
        has("Line 5:", "already has a unit type");
        has("Line 6:", "Project name is needed");
        has("Line 7:", "more cells than headings");
        assert!(!found.iter().any(|error| error.starts_with("Line 2:")));
    }

    #[test]
    fn a_wrong_file_is_refused() {
        let read = |text: &str| read(text, &[], &[]).unwrap_err().join(" ");
        assert!(read(" \n").contains("empty"));
        assert!(read(HEAD).contains("no lines"));
        assert!(read("Name,Price\nx,1").contains("needs the heading \"Project\""));
        let twice = HEAD.replace("BHK", "Area");
        assert!(read(&twice).contains("same heading"));
        assert!(read("\u{fffd}PNG").contains("CSV UTF-8"));
        let many = "P,Plots,Baner,Plot,,1,\n".repeat(MAX_ROWS + 1);
        assert!(errors(&many).last().unwrap().contains("more"));
    }

    #[test]
    fn excel_dates_and_semicolons_are_fine() {
        for (text, expected) in [
            ("2027-12-31", "2027-12-31"),
            ("31-12-2027", "2027-12-31"),
            ("31/12/2027", "2027-12-31"),
            ("5/1/2027", "2027-01-05"),
            ("soon", "soon"),
        ] {
            assert_eq!(date_text(text), expected);
        }
        let file = format!("{HEAD}Park,Plots,Baner,Plot,,40,").replace(',', ";");
        assert_eq!(super::read(&file, &[], &[]).unwrap()[0].area, "Baner");
    }

    #[test]
    fn an_existing_project_only_gets_new_unit_types() {
        let first = read(&format!("{HEAD}Park,Apartment,Baner,Flat,2,85,4"), &[], &[]);
        let mut existing = first.unwrap();
        existing[0].id = 7;
        let line = format!("{HEAD}PARK,Villas,Wakad,Flat,3,120,\n");
        let found = read(&line, &existing, &[]).unwrap();
        assert_eq!((found[0].id, found[0].area.as_str()), (7, "Baner"));
        assert_eq!(found[0].units.len(), 1);

        let again = format!("{HEAD}Park,,,Flat,2,85,9");
        let errors = read(&again, &existing, &[]).unwrap_err();
        assert!(errors[0].contains("already has a unit type"), "{errors:?}");
    }
}
