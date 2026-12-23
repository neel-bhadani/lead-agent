//! Reads dashboard forms whose inputs can repeat or differ for every builder.

use chrono::{NaiveDate, NaiveTime};

/// The inputs of a form in order, a bit like $request->all() in Laravel.
#[derive(Debug, Default)]
pub struct FormData(pub Vec<(String, String)>);

impl FormData {
    /// The first input with this name, without spaces around it, or "".
    pub fn get(&self, name: &str) -> String {
        self.all(name).into_iter().next().unwrap_or_default()
    }

    /// If the form had this input at all, even an empty one.
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(key, _)| key == name)
    }

    /// Every input with this name, like name[] in PHP.
    pub fn all(&self, name: &str) -> Vec<String> {
        self.0
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.trim().to_string())
            .collect()
    }

    /// Rows made of two inputs that repeat together. Empty rows are left out.
    pub fn pairs(&self, first: &str, second: &str) -> Vec<(String, String)> {
        self.all(first)
            .into_iter()
            .zip(self.all(second))
            .filter(|(a, b)| !a.is_empty() || !b.is_empty())
            .collect()
    }
}

/// The non-empty lines of a big text box.
pub fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

pub fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

pub fn time(text: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(text, "%H:%M").ok()
}

/// Collects all problems, so the builder can fix them in one go.
#[derive(Default)]
pub struct Errors(pub Vec<String>);

impl Errors {
    pub fn check(&mut self, ok: bool, message: impl Into<String>) {
        if !ok {
            self.0.push(message.into());
        }
    }

    /// The value, or a problem and None.
    pub fn need<T>(&mut self, value: Option<T>, message: impl Into<String>) -> Option<T> {
        self.check(value.is_some(), message);
        value
    }

    /// For a text that may not be longer than `max` letters.
    pub fn short(&mut self, label: &str, text: &str, max: usize) {
        self.check(
            text.chars().count() <= max,
            format!("{label} can have at most {max} characters."),
        );
    }
}
