//! Splits a chat message into simple words and numbers, so other files can look for
//! dates, names and types in it. It knows English, Hindi and Hindi in English letters.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    /// Only digits, as they were written: "09" keeps its zero.
    Number(String),
    /// Small letters.
    Word(String),
    /// One of : / . - between two numbers.
    Sign(char),
}

/// Words that change nothing. The AI may leave them out when it copies a few words.
const FILLERS: [&str; 16] = [
    "at", "on", "the", "ko", "around", "about", "of", "in", "please", "for", "st", "nd", "rd",
    "th", "को", "a",
];

impl Token {
    pub fn word(&self) -> &str {
        match self {
            Self::Word(word) => word,
            _ => "",
        }
    }

    pub fn number(&self) -> Option<u32> {
        match self {
            Self::Number(digits) => digits.parse().ok(),
            _ => None,
        }
    }

    pub fn is_filler(&self) -> bool {
        FILLERS.contains(&self.word())
    }
}

/// "26th Dec, 4:30pm" becomes 26, th, dec, 4, :, 30, pm.
pub fn tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text
        .chars()
        .filter(|c| !matches!(c, '\'' | '’'))
        .flat_map(simple)
        .collect();
    let digit = |i: usize| chars.get(i).is_some_and(char::is_ascii_digit);
    let mut found = vec![];
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        if digit(i) {
            i += digits_from(&chars, i);
            let mut number: String = chars[start..i].iter().collect();
            // "1,050" is one number, but "10, 11" and "10,11" are two.
            let mut end = i;
            let mut joined = number.clone();
            let mut last = 0;
            while chars.get(end) == Some(&',') && digit(end + 1) {
                last = digits_from(&chars, end + 1);
                joined.extend(&chars[end + 1..end + 1 + last]);
                end += 1 + last;
            }
            if last == 3 {
                (number, i) = (joined, end);
            }
            found.push(Token::Number(number));
        } else if is_letter(chars[i]) {
            while chars.get(i).is_some_and(|c| is_letter(*c)) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            // "a.m." and "p.m."
            let before = found.last().map_or("", Token::word);
            if word == "m" && matches!(before, "a" | "p") {
                let joined = format!("{before}m");
                found.pop();
                found.push(Token::Word(joined));
            } else {
                found.push(Token::Word(word));
            }
        } else {
            let sign = chars[i];
            let between = start > 0 && digit(start - 1) && digit(i + 1);
            let is_sign = match sign {
                ':' | '/' | '.' => between,
                '-' => {
                    let before = chars[..i].iter().rev().find(|c| **c != ' ');
                    let after = chars[i + 1..].iter().find(|c| **c != ' ');
                    [before, after]
                        .iter()
                        .all(|c| c.is_some_and(char::is_ascii_digit))
                }
                _ => false,
            };
            if is_sign {
                found.push(Token::Sign(sign));
            }
            i += 1;
        }
    }
    found
}

fn digits_from(chars: &[char], start: usize) -> usize {
    let digits = chars[start..].iter();
    digits.take_while(|c| c.is_ascii_digit()).count()
}

/// Hindi letters have signs that Rust does not count as letters.
fn is_letter(c: char) -> bool {
    c.is_alphabetic() || ('\u{0900}'..='\u{0963}').contains(&c)
}

/// Small letters, normal digits and one kind of dash.
fn simple(c: char) -> Vec<char> {
    match c {
        '०'..='९' => vec![char::from(b'0' + (u32::from(c) - u32::from('०')) as u8)],
        '–' | '—' => vec!['-'],
        _ => c.to_lowercase().collect(),
    }
}

/// Where `wanted` was last said in `message`. Fillers don't count, so "tomorrow 4 pm"
/// is found in "tomorrow at 4pm".
pub fn find(message: &[Token], wanted: &[Token]) -> Option<Range<usize>> {
    let wanted: Vec<&Token> = wanted.iter().filter(|t| !t.is_filler()).collect();
    let places: Vec<usize> = (0..message.len())
        .filter(|i| !message[*i].is_filler())
        .collect();
    if wanted.is_empty() {
        return None;
    }
    places
        .windows(wanted.len())
        .rev()
        .find(|window| window.iter().zip(&wanted).all(|(i, w)| message[*i] == **w))
        .map(|window| window[0]..window[window.len() - 1] + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(tokens: &[Token]) -> String {
        let texts = tokens.iter().map(|token| match token {
            Token::Number(text) | Token::Word(text) => text.clone(),
            Token::Sign(sign) => sign.to_string(),
        });
        texts.collect::<Vec<_>>().join("|")
    }

    #[test]
    fn splits_messages_the_way_buyers_write_them() {
        for (message, expected) in [
            ("26th Dec, 4:30PM", "26|th|dec|4|:|30|pm"),
            ("at 11 a.m. please", "at|11|am|please"),
            ("5 o'clock can't", "5|oclock|cant"),
            ("1,050 sq ft", "1050|sq|ft"),
            ("10,11 or 4 - 5", "10|11|or|4|-|5"),
            ("२ बजे, 26-12-2026", "2|बजे|26|-|12|-|2026"),
            ("Really? Yes. 3BHK", "really|yes|3|bhk"),
        ] {
            assert_eq!(text(&tokens(message)), expected);
        }
    }

    #[test]
    fn finds_copied_words_without_the_fillers() {
        let message = tokens("Tomorrow at 4 pm, no, tomorrow at 5pm");
        assert_eq!(find(&message, &tokens("tomorrow 5 pm")), Some(5..9));
        assert_eq!(find(&message, &tokens("at 4pm")), Some(2..4));
        assert_eq!(find(&message, &tokens("4 pm tomorrow")), None);
        assert_eq!(find(&message, &tokens("at the")), None);
        assert_eq!(find(&message, &tokens("")), None);
    }
}
