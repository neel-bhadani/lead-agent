//! Reads amounts of money the way buyers in India write them. Only whole numbers are
//! used inside, so nothing is ever rounded.

use crate::projects::LAKH;

const CRORE: u64 = 100 * LAKH;
/// 1 lakh to 100 crore. Anything else is a misunderstanding.
const SENSIBLE: std::ops::RangeInclusive<u64> = LAKH..=100 * CRORE;

#[derive(Debug, PartialEq)]
enum Token {
    Number(String),
    Word(String),
}

/// "90 lakh", "90L", "1.2 cr", "8845000" or "90,00,000" in rupees. Of a range it
/// takes the highest. None means that the buyer must be asked.
pub fn parse_budget(text: &str) -> Option<u64> {
    let tokens = tokens(text);
    let mut amounts: Vec<u64> = vec![];
    let mut only_small = true;
    // Set right after "1 crore", so "1 crore 20 lakh" can be added up.
    let mut after_crore = false;
    let mut after_unit = false;
    let mut i = 0;
    while i < tokens.len() {
        let digits = match &tokens[i] {
            Token::Number(digits) => digits,
            Token::Word(word) => {
                if word != "and" {
                    (after_crore, after_unit) = (false, false);
                }
                i += 1;
                continue;
            }
        };
        i += 1;
        // "90-lakh" is the same as "90 lakh".
        let dash = tokens.get(i) == Some(&Token::Word("-".to_string()));
        let next = |i: usize| match tokens.get(i) {
            Some(Token::Word(word)) => word.as_str(),
            _ => "",
        };
        let word = if dash && unit(next(i + 1)).is_some() {
            i += 1;
            next(i)
        } else {
            next(i)
        };
        // Too easy to get wrong, so ask.
        if ["k", "thousand", "hazar", "hazaar", "million", "m"].contains(&word) {
            return None;
        }

        if let Some(unit) = unit(word) {
            i += 1;
            let amount = exact(digits, unit)?;
            match amounts.last_mut() {
                Some(crores) if after_crore && unit == LAKH && amount < CRORE => *crores += amount,
                _ => amounts.push(amount),
            }
            after_crore = unit == CRORE;
            after_unit = true;
            only_small = false;
        } else {
            let amount = exact(digits, 1);
            if let Some(amount) = amount.filter(|amount| *amount >= LAKH) {
                amounts.push(amount);
                only_small = false;
            } else if after_unit && !["bhk", "bedroom", "bedrooms", "bed"].contains(&word) {
                return None; // "1 crore 20" may mean 1.2 crore
            }
            (after_crore, after_unit) = (false, false);
        }
    }
    // A small number alone, such as "90", may mean 90 lakh. The buyer has to say so.
    amounts
        .into_iter()
        .max()
        .filter(|amount| !only_small && SENSIBLE.contains(amount))
}

/// The price in the dashboard form, which is always in lakh: "85" or "88.45".
pub fn parse_lakh(text: &str) -> Option<u64> {
    exact(text.trim(), LAKH).filter(|amount| SENSIBLE.contains(amount))
}

fn unit(word: &str) -> Option<u64> {
    match word {
        "l" | "lakh" | "lakhs" | "lac" | "lacs" | "lk" | "लाख" => Some(LAKH),
        "cr" | "crs" | "crore" | "crores" | "करोड़" | "करोड" => Some(CRORE),
        _ => None,
    }
}

/// Splits "90L" into 90 and "l". Commas and dots stay in a number, but only between digits.
fn tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().filter_map(simple).collect();
    let digit = |i: usize| chars.get(i).is_some_and(char::is_ascii_digit);
    let mut tokens = vec![];
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        if digit(i) {
            while digit(i) || (matches!(chars.get(i), Some(',' | '.')) && digit(i + 1)) {
                i += 1;
            }
            tokens.push(Token::Number(chars[start..i].iter().collect()));
        } else if is_letter(chars[i]) {
            while chars.get(i).is_some_and(|c| is_letter(*c)) {
                i += 1;
            }
            tokens.push(Token::Word(chars[start..i].iter().collect()));
        } else {
            if chars[i] == '-' {
                tokens.push(Token::Word("-".to_string()));
            }
            i += 1;
        }
    }
    tokens
}

/// Hindi letters have signs that Rust does not count as letters.
fn is_letter(c: char) -> bool {
    c.is_alphabetic() || ('\u{0900}'..='\u{0963}').contains(&c)
}

/// Small letters, normal digits and one kind of dash.
fn simple(c: char) -> Option<char> {
    match c {
        '०'..='९' => char::from_digit(u32::from(c) - u32::from('०'), 10),
        '–' | '—' => Some('-'),
        _ => c.to_lowercase().next(),
    }
}

/// "88.45" times `unit`. None if it is not a clear number or not a whole rupee.
fn exact(number: &str, unit: u64) -> Option<u64> {
    let (whole, decimals) = number.split_once('.').unwrap_or((number, ""));
    let groups: Vec<&str> = whole.split(',').collect();
    if let [first, middle @ .., last] = groups.as_slice() {
        let sizes = (1..=3).contains(&first.len())
            && last.len() == 3
            && middle.iter().all(|group| (2..=3).contains(&group.len()));
        if !sizes {
            return None;
        }
    }
    let whole = groups.concat();
    let all_digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !all_digits(&whole) || !all_digits(decimals) {
        return None;
    }

    let decimals = decimals.trim_end_matches('0');
    let extra = if decimals.is_empty() {
        0
    } else {
        let size = 10u64.checked_pow(decimals.len().try_into().ok()?)?;
        if !unit.is_multiple_of(size) {
            return None;
        }
        decimals.parse::<u64>().ok()? * (unit / size)
    };
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(unit)?
        .checked_add(extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_are_read_the_way_buyers_write_them() {
        for (text, rupees) in [
            ("90 lakh", 9_000_000),
            ("90lakh", 9_000_000),
            ("90L", 9_000_000),
            ("89.5 lakh", 8_950_000),
            ("8845000", 8_845_000),
            ("90,00,000", 9_000_000),
            ("1.2 crore", 12_000_000),
            ("1.2 cr", 12_000_000),
            ("88.45 lakh", 8_845_000),
            ("₹88,45,000/-", 8_845_000),
            ("Rs. 90 Lacs", 9_000_000),
            ("1.2Cr.", 12_000_000),
            ("9000000.0", 9_000_000),
            ("under 90 lakh please", 9_000_000),
            ("1 crore 20 lakh", 12_000_000),
            ("1 crore and 5 lakh", 10_500_000),
            ("80-90 lakh", 9_000_000),
            ("80 lakh to 1 crore", 10_000_000),
            ("1 crore - 90 lakh", 10_000_000),
            ("90-lakh", 9_000_000),
            ("2 BHK under 90 lakh", 9_000_000),
            ("90 lakh, 2 BHK", 9_000_000),
            ("९० लाख", 9_000_000),
            ("1.5 करोड़", 15_000_000),
            ("1.2345678 crore", 12_345_678),
        ] {
            assert_eq!(parse_budget(text), Some(rupees), "{text}");
        }
    }

    #[test]
    fn unclear_budgets_are_not_guessed() {
        for text in [
            "",
            "90",
            "-90",
            "80 to 90",
            "1.2",
            "90000",
            "90k",
            "9 million",
            "1 crore 20",
            "cheap",
            "0 lakh",
            "9800000000",
            "8845000 lakh",
            "1.2.3 crore",
            "9,0 lakh",
            "88.4567891 lakh",
            "99999999999999999999 crore",
        ] {
            assert_eq!(parse_budget(text), None, "{text}");
        }
    }

    #[test]
    fn the_dashboard_price_is_in_lakh() {
        assert_eq!(parse_lakh("85"), Some(8_500_000));
        assert_eq!(parse_lakh("88.45"), Some(8_845_000));
        for text in ["", "0", "-5", "1e3", "10001", "85 lakh"] {
            assert_eq!(parse_lakh(text), None, "{text}");
        }
    }
}
