//! Estimates what the AI cost, from the prices in ai-prices.json. The file is built into
//! the program, so a changed price needs a restart with cargo run.

use std::sync::LazyLock;

use chrono::NaiveDate;
use serde::Deserialize;

use crate::llm::{Spent, Tokens};

static PRICES: LazyLock<Prices> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../ai-prices.json")).expect("a test reads this file too")
});

#[derive(Deserialize)]
pub struct Prices {
    /// When somebody last compared the file with the official pages.
    pub checked_on: NaiveDate,
    models: Vec<Price>,
}

/// In US dollars for a million tokens.
#[derive(Deserialize)]
struct Price {
    model: String,
    /// The first month of this price, such as "2027-01". None means always.
    from: Option<String>,
    input: f64,
    /// None if saving to the cache costs the same as normal input.
    cache_write: Option<f64>,
    cache_read: f64,
    output: f64,
}

pub fn prices() -> &'static Prices {
    &PRICES
}

impl Prices {
    /// In US dollars. None if the file has no price for this model. `month` is like 2026-12.
    pub fn cost(&self, month: &str, spent: &Spent) -> Option<f64> {
        let price = self
            .models
            .iter()
            .filter(|price| price.model == spent.model)
            .filter(|price| price.from.as_deref().is_none_or(|from| from <= month))
            .max_by_key(|price| price.from.as_deref())?;
        let Tokens {
            input,
            cache_write,
            cache_read,
            output,
        } = spent.tokens;
        let sum = input as f64 * price.input
            + cache_write as f64 * price.cache_write.unwrap_or(price.input)
            + cache_read as f64 * price.cache_read
            + output as f64 * price.output;
        Some(sum / 1_000_000.0)
    }

    /// For all models together, such as "about $1.25". It never hides an unknown price.
    pub fn total(&self, month: &str, spent: &[Spent]) -> String {
        let costs: Vec<Option<f64>> = spent.iter().map(|s| self.cost(month, s)).collect();
        let known: f64 = costs.iter().flatten().sum();
        match costs.iter().all(Option::is_some) {
            true => dollars(known),
            false if known > 0.0 => format!("{} and an unknown part", dollars(known)),
            false => "Price not known".to_string(),
        }
    }
}

/// Small amounts get more decimals, because one chat costs less than a cent.
pub fn dollars(amount: f64) -> String {
    match amount {
        0.0 => "$0".to_string(),
        a if a < 0.0001 => "under $0.0001".to_string(),
        a if a < 1.0 => format!("${a:.4}"),
        a => format!("${a:.2}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spent(model: &str, tokens: Tokens) -> Spent {
        Spent {
            model: model.to_string(),
            tokens,
        }
    }

    const MILLION: Tokens = Tokens {
        input: 1_000_000,
        cache_write: 1_000_000,
        cache_read: 1_000_000,
        output: 1_000_000,
    };

    #[test]
    fn each_kind_of_token_has_its_own_price() {
        let haiku = spent("claude-haiku-5-5", MILLION);
        let cost = prices().cost("2026-12", &haiku).unwrap();
        assert!((cost - (0.10 + 0.125 + 0.01 + 0.50)).abs() < 1e-9);
    }

    #[test]
    fn a_price_can_change_with_a_month() {
        let flash = spent(
            "gemini-3.8-flash",
            Tokens {
                output: 1_000_000,
                ..Tokens::default()
            },
        );
        assert_eq!(prices().cost("2026-12", &flash), Some(3.75));
        assert_eq!(prices().cost("2027-01", &flash), Some(7.50));
        assert_eq!(prices().cost("2028-02", &flash), Some(7.50));
    }

    #[test]
    fn an_unknown_price_is_never_shown_as_free() {
        let new = spent("claude-new-model", MILLION);
        let haiku = spent("claude-haiku-5-5", MILLION);
        assert_eq!(prices().total("2026-12", &[]), "$0");
        let total = prices().total("2026-12", std::slice::from_ref(&new));
        assert_eq!(total, "Price not known");
        let total = prices().total("2026-12", &[haiku, new]);
        assert_eq!(total, "$0.7350 and an unknown part");
        assert_eq!(dollars(0.00001), "under $0.0001");
        assert_eq!(dollars(12.345), "$12.35");
    }
}
