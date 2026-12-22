use serde::Serialize;

/// One real estate project. Prices are in lakh rupees (85 = Rs 85 lakh).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub name: String,
    pub area: String,
    pub bhk: u8,
    pub price_lakh: u32,
}

/// Fake data for now. A database replaces this in step 5.
pub fn fake_projects() -> Vec<Project> {
    vec![
        Project {
            name: "Demo Green Heights".to_string(),
            area: "Baner".to_string(),
            bhk: 2,
            price_lakh: 85,
        },
        Project {
            name: "Demo Sky Towers".to_string(),
            area: "Baner".to_string(),
            bhk: 3,
            price_lakh: 125,
        },
        Project {
            name: "Demo Lake View".to_string(),
            area: "Wakad".to_string(),
            bhk: 2,
            price_lakh: 70,
        },
        Project {
            name: "Demo Palm Court".to_string(),
            area: "Hinjewadi".to_string(),
            bhk: 1,
            price_lakh: 45,
        },
    ]
}

/// Finds projects in `area` (any letter case) with exactly `bhk` bedrooms,
/// costing `max_price_lakh` or less.
pub fn search_projects(
    projects: &[Project],
    area: &str,
    bhk: u8,
    max_price_lakh: u32,
) -> Vec<Project> {
    let area = area.to_lowercase();

    projects
        .iter()
        .filter(|p| p.area.to_lowercase() == area && p.bhk == bhk && p.price_lakh <= max_price_lakh)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_matching_project() {
        // The budget equals the price, so this also checks the limit is inclusive.
        let results = search_projects(&fake_projects(), "Baner", 2, 85);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Demo Green Heights");
    }

    #[test]
    fn returns_nothing_when_no_project_matches() {
        // Wakad exists, but only with 2 BHK.
        let results = search_projects(&fake_projects(), "Wakad", 3, 500);

        assert!(results.is_empty());
    }

    #[test]
    fn ignores_letter_case_in_area() {
        let results = search_projects(&fake_projects(), "bAnEr", 2, 100);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Demo Green Heights");
    }

    #[test]
    fn excludes_projects_over_budget() {
        // The matching project costs 85, one more than this budget.
        let results = search_projects(&fake_projects(), "Baner", 2, 84);

        assert!(results.is_empty());
    }
}
