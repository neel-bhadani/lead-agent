//! The builder's look, in one place. Step 7 will turn these into settings.

pub const BUILDER_NAME: &str = "Demo Homes";
/// White text is shown on this colour, so it must be dark enough to read.
pub const MAIN_COLOUR: &str = "#0f5f50";

/// A tiny stylesheet with the colour. style.css uses it as var(--main).
pub fn css() -> String {
    format!(":root {{ --main: {MAIN_COLOUR}; }}\n")
}

/// The letter in the small square logo.
pub fn initial() -> char {
    BUILDER_NAME.chars().next().unwrap_or('H')
}
