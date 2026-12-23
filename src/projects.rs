use serde::Serialize;

/// One real estate project. Prices are in lakh rupees (85 = Rs 85 lakh).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub name: String,
    pub area: String,
    /// Flat, Villa and so on.
    #[serde(rename = "type")]
    pub kind: String,
    pub bhk: u8,
    pub price_lakh: u32,
}

/// Fake projects for the database seed.
pub fn fake_projects() -> [Project; 4] {
    let project = |name: &str, area: &str, bhk, price_lakh| Project {
        name: name.to_string(),
        area: area.to_string(),
        kind: "Flat".to_string(),
        bhk,
        price_lakh,
    };

    [
        project("Demo Green Heights", "Baner", 2, 85),
        project("Demo Sky Towers", "Baner", 3, 125),
        project("Demo Lake View", "Wakad", 2, 70),
        project("Demo Palm Court", "Hinjewadi", 1, 45),
    ]
}
