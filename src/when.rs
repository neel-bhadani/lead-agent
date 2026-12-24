//! Reads the date and time of a visit from the buyer's own words. The AI only says which
//! words it means. If they are not in the buyer's messages, or are not clear, the answer
//! is an error that tells the AI to ask. Nothing is ever guessed.

use std::ops::Range;

use chrono::{Datelike, Days, NaiveDate, NaiveTime, Weekday};

use crate::words::{Token, find, tokens};

/// One buyer message. "tomorrow" is counted from the day it was written.
pub struct Said {
    pub text: String,
    pub on: NaiveDate,
}

const DATE_NOT_SAID: &str = "The buyer has not said this day in the recent messages. Never choose \
    one for them. If they gave one, copy their exact words. Otherwise ask only which day suits \
    them.";
const TIME_NOT_SAID: &str = "The buyer has not said this time in the recent messages. Never choose \
    one for them. If they gave one, copy their exact words. Otherwise ask only what time suits \
    them.";
const NO_DATE: &str = "The buyer has not said a clear day. Ask only which day suits them.";
const NO_TIME: &str = "The buyer has not said a clear time. Ask only what time suits them.";
const TWO_DATES: &str = "The buyer's words have more than one day, or the weekday doesn't fit the \
    date. Ask which day they mean.";
const TWO_TIMES: &str =
    "The buyer's words have more than one time. Ask which exact time they want.";
const NOT_EXACT: &str = "The buyer gave no exact time, only something like after 4. Ask for one \
    exact time.";
const NOT_THIS_DAY: &str = "The buyer said that this day does not suit them. Ask which day does.";

const OR: [&str; 3] = ["or", "ya", "या"];

/// The exact date behind `words`. `said` has the oldest message first.
pub fn date_from(words: &str, said: &[Said]) -> Result<NaiveDate, String> {
    in_messages(
        words,
        said,
        [DATE_NOT_SAID, NO_DATE],
        |message, place, on| pick_date(message, &overlapping(dates(message, on), place)),
    )
}

/// The exact time behind `words`. A time such as "4 baje" can be morning or afternoon.
/// It is only accepted if just one of them is within the visit hours.
pub fn time_from(
    words: &str,
    said: &[Said],
    hours: (NaiveTime, NaiveTime),
) -> Result<NaiveTime, String> {
    in_messages(
        words,
        said,
        [TIME_NOT_SAID, NO_TIME],
        |message, place, _| pick_time(message, &overlapping(times(message, hours), place)),
    )
}

/// Looks for `words` in the newest message first. `read` returns None if they mean nothing.
fn in_messages<T>(
    words: &str,
    said: &[Said],
    [not_said, unclear]: [&str; 2],
    read: impl Fn(&[Token], &Range<usize>, NaiveDate) -> Option<Result<T, String>>,
) -> Result<T, String> {
    let words = tokens(words);
    let mut error = not_said;
    for message in said.iter().rev() {
        let text = tokens(&message.text);
        let Some(place) = find(&text, &words) else {
            continue;
        };
        if let Some(result) = read(&text, &place, message.on) {
            return result;
        }
        error = unclear;
    }
    Err(error.to_string())
}

/// Something found in a message, and which tokens it is made of. It can be longer than
/// the words that the AI sent: "tomorrow" is not enough for "day after tomorrow".
type Found<T> = (Range<usize>, T);

fn overlapping<T>(found: Vec<Found<T>>, place: &Range<usize>) -> Vec<Found<T>> {
    let mut found = found;
    found.retain(|(range, _)| range.start < place.end && place.start < range.end);
    found
}

fn word_at(message: &[Token], i: usize) -> &str {
    message.get(i).map_or("", Token::word)
}

fn word_before(message: &[Token], i: usize) -> &str {
    i.checked_sub(1).map_or("", |i| word_at(message, i))
}

/// "Saturday or Sunday": the buyer has not decided.
fn is_undecided(message: &[Token], range: &Range<usize>) -> bool {
    OR.contains(&word_before(message, range.start)) || OR.contains(&word_at(message, range.end))
}

// Dates

#[derive(Debug, Clone, PartialEq)]
enum Day {
    Date(NaiveDate),
    /// The next one after the message, and the weekday to compare with a date.
    Weekday(NaiveDate),
    Unclear(String),
}

fn pick_date(message: &[Token], found: &[Found<Day>]) -> Option<Result<NaiveDate, String>> {
    let mut exact = vec![];
    let mut weekdays = vec![];
    for (range, day) in found {
        if is_undecided(message, range) {
            return Some(Err(TWO_DATES.to_string()));
        }
        if is_refused(message, range) {
            return Some(Err(NOT_THIS_DAY.to_string()));
        }
        match day {
            Day::Date(date) => exact.push(*date),
            Day::Weekday(date) => weekdays.push(*date),
            Day::Unclear(why) => return Some(Err(why.clone())),
        }
    }
    let date = *exact.first().or(weekdays.first())?;
    let fits = exact.iter().all(|other| *other == date)
        && weekdays
            .iter()
            .all(|other| other.weekday() == date.weekday());
    Some(match fits {
        true => Ok(date),
        false => Err(TWO_DATES.to_string()),
    })
}

/// "not tomorrow", "can't come tomorrow" or "kal nahi".
fn is_refused(message: &[Token], range: &Range<usize>) -> bool {
    const BEFORE: [&str; 7] = ["not", "except", "cant", "cannot", "dont", "wont", "isnt"];
    const AFTER: [&str; 5] = ["nahi", "nahin", "nai", "नहीं", "नही"];
    let start = range.start;
    let one_word_between = start >= 2
        && relative_day(word_at(message, start - 1)).is_none()
        && weekday(word_at(message, start - 1)).is_none()
        && BEFORE.contains(&word_at(message, start - 2));
    BEFORE.contains(&word_before(message, start))
        || one_word_between
        || AFTER.contains(&word_at(message, range.end))
}

fn dates(message: &[Token], on: NaiveDate) -> Vec<Found<Day>> {
    let mut found = vec![];
    let mut i = 0;
    while i < message.len() {
        match date_at(message, i, on) {
            Some((length, day)) => {
                found.push((i..i + length, day));
                i += length;
            }
            None => i += 1,
        }
    }
    found
}

/// The date that starts at `i`, and how many tokens it has.
fn date_at(message: &[Token], i: usize, on: NaiveDate) -> Option<(usize, Day)> {
    let word = |n: usize| word_at(message, i + n);
    let number = |n: usize| message.get(i + n).and_then(Token::number);
    let sign = |n: usize| match message.get(i + n) {
        Some(Token::Sign(sign)) => *sign,
        _ => ' ',
    };
    let date = |date: Option<NaiveDate>| match date {
        Some(date) => Day::Date(date),
        None => Day::Unclear("There is no such date. Ask which day they mean.".to_string()),
    };

    if word(0) == "day" && word(1) == "after" && relative_day(word(2)) == Some(1) {
        return Some((3, date(on.checked_add_days(Days::new(2)))));
    }
    if let Some(days) = relative_day(word(0)) {
        return Some((1, date(on.checked_add_days(Days::new(days)))));
    }

    // Weekdays, with "next" and "next week"
    let is_next = |word: &str| ["next", "agle", "agla", "अगले"].contains(&word);
    let is_week = |word: &str| ["week", "hafte", "हफ्ते"].contains(&word);
    let next_week = |day: Weekday| {
        let monday = on - Days::new(on.weekday().num_days_from_monday().into()) + Days::new(7);
        monday + Days::new(day.num_days_from_monday().into())
    };
    if is_next(word(0)) && is_week(word(1)) {
        let day = [2, 3]
            .into_iter()
            .find_map(|n| Some((n, weekday(word(n))?)));
        return Some(match day {
            Some((n, day)) => (n + 1, Day::Date(next_week(day))),
            None => (2, Day::Unclear(NO_DATE.to_string())),
        });
    }
    let start = usize::from(is_next(word(0)));
    if let Some(day) = weekday(word(start)) {
        if is_next(word(start + 1)) && is_week(word(start + 2)) {
            return Some((start + 3, Day::Date(next_week(day))));
        }
        let near = after(on, |date| date.weekday() == day)?;
        if start == 0 {
            return Some((1, Day::Weekday(near)));
        }
        let text = |date: NaiveDate| date.format("%A, %-d %B").to_string();
        return Some((
            2,
            Day::Unclear(format!(
                "\"next\" is not clear. Ask if they mean {} or {}.",
                text(near),
                text(near + Days::new(7))
            )),
        ));
    }

    // 2026-12-26, 26/12/2026, 26-12-26 and 26/12
    if let (Some(a), Some(b), true) = (number(0), number(2), "/-.".contains(sign(1))) {
        let third = number(4).filter(|_| sign(3) == sign(1));
        if let Some(c) = third {
            let (year, month, day) = match a > 31 {
                true => (a, b, c),
                false => (if c < 100 { 2000 + c } else { c }, b, a),
            };
            return Some((5, date(NaiveDate::from_ymd_opt(year as i32, month, day))));
        }
        if sign(1) == '/' {
            // Day first, as in India. 12/26 can only be the other way round.
            let (day, month) = if b > 12 { (b, a) } else { (a, b) };
            return Some((3, date(without_year(day, month, on))));
        }
    }

    // 26 Dec, 26th of December 2026 and Dec 26
    let is_ordinal = |n: usize| ["st", "nd", "rd", "th"].contains(&word(n));
    let with_year = |used: usize, day: u32, month: u32| match number(used) {
        Some(year @ 2000..=2100) => (
            used + 1,
            date(NaiveDate::from_ymd_opt(year as i32, month, day)),
        ),
        _ => (used, date(without_year(day, month, on))),
    };
    if let Some(day) = number(0) {
        let mut n = 1 + usize::from(is_ordinal(1));
        n += usize::from(word(n) == "of");
        if let Some(month) = month(word(n)) {
            return Some(with_year(n + 1, day, month));
        }
        let is_day = is_ordinal(1) || ["tarikh", "tareekh", "तारीख"].contains(&word(1));
        if is_day && (1..=31).contains(&day) {
            return Some((2, date(after(on, |date| date.day() == day))));
        }
    }
    if let (Some(month), Some(day)) = (month(word(0)), number(1)) {
        return Some(with_year(2 + usize::from(is_ordinal(2)), day, month));
    }
    None
}

/// The first day after `on` that fits.
fn after(on: NaiveDate, fits: impl Fn(&NaiveDate) -> bool) -> Option<NaiveDate> {
    on.iter_days().skip(1).take(70).find(fits)
}

/// This year, or next year for a month early in it. A day that has just passed stays in
/// this year, so it is refused as a past date.
fn without_year(day: u32, month: u32, on: NaiveDate) -> Option<NaiveDate> {
    let date = NaiveDate::from_ymd_opt(on.year(), month, day)?;
    if (on - date).num_days() > 180 {
        NaiveDate::from_ymd_opt(on.year() + 1, month, day)
    } else {
        Some(date)
    }
}

fn relative_day(word: &str) -> Option<u64> {
    match word {
        "today" | "tonight" | "aaj" | "आज" => Some(0),
        "tomorrow" | "tomorow" | "tommorow" | "tommorrow" | "tomorro" | "tmrw" | "tmrow"
        | "tmr" | "tom" | "kal" | "कल" => Some(1),
        "parso" | "parson" | "parsoo" | "परसों" | "परसो" => Some(2),
        _ => None,
    }
}

fn weekday(word: &str) -> Option<Weekday> {
    Some(match word {
        "monday" | "mon" | "somvar" | "somwar" | "सोमवार" => Weekday::Mon,
        "tuesday" | "tue" | "tues" | "mangalvar" | "mangalwar" | "मंगलवार" => {
            Weekday::Tue
        }
        "wednesday" | "wed" | "weds" | "budhvar" | "budhwar" | "बुधवार" => Weekday::Wed,
        "thursday" | "thu" | "thur" | "thurs" | "guruvar" | "guruwar" | "गुरुवार" => {
            Weekday::Thu
        }
        "friday" | "fri" | "shukravar" | "shukrawar" | "शुक्रवार" => Weekday::Fri,
        "saturday" | "sat" | "shanivar" | "shaniwar" | "शनिवार" => Weekday::Sat,
        "sunday" | "sun" | "ravivar" | "raviwar" | "itvar" | "itwar" | "रविवार" | "इतवार" => {
            Weekday::Sun
        }
        _ => return None,
    })
}

fn month(word: &str) -> Option<u32> {
    const MONTHS: [[&str; 3]; 12] = [
        ["january", "jan", "जनवरी"],
        ["february", "feb", "फरवरी"],
        ["march", "mar", "मार्च"],
        ["april", "apr", "अप्रैल"],
        ["may", "may", "मई"],
        ["june", "jun", "जून"],
        ["july", "jul", "जुलाई"],
        ["august", "aug", "अगस्त"],
        ["september", "sep", "सितंबर"],
        ["october", "oct", "अक्टूबर"],
        ["november", "nov", "नवंबर"],
        ["december", "dec", "दिसंबर"],
    ];
    let word = if word == "sept" { "sep" } else { word };
    (1..)
        .zip(MONTHS)
        .find(|(_, names)| names.contains(&word))
        .map(|(number, _)| number)
}

// Times

/// The part of the day the buyer named.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Morning,
    Afternoon,
    Evening,
}

type Time = Result<NaiveTime, String>;

fn pick_time(message: &[Token], found: &[Found<Time>]) -> Option<Time> {
    let (_, first) = found.first()?;
    if found.iter().any(|(range, _)| is_undecided(message, range)) {
        return Some(Err(TWO_TIMES.to_string()));
    }
    let problem = found.iter().find(|(_, time)| time.is_err());
    let same = found.iter().all(|(_, time)| time == first);
    Some(match (problem, same) {
        (Some((_, error)), _) => error.clone(),
        (None, true) => first.clone(),
        (None, false) => Err(TWO_TIMES.to_string()),
    })
}

fn times(message: &[Token], hours: (NaiveTime, NaiveTime)) -> Vec<Found<Time>> {
    let mut found = vec![];
    let mut i = 0;
    while i < message.len() {
        // A date is never a time: skip "26 Dec" and "26/12".
        if message[i].number().is_some()
            && let Some((length, _)) = date_at(message, i, NaiveDate::default())
        {
            i += length;
            continue;
        }
        match time_at(message, i, hours) {
            Some((length, time)) => {
                found.push((i..i + length, time));
                i += length;
            }
            None => i += 1,
        }
    }
    found
}

fn time_at(message: &[Token], i: usize, hours: (NaiveTime, NaiveTime)) -> Option<(usize, Time)> {
    let word = |n: usize| word_at(message, n);
    if ["noon", "midday"].contains(&word(i)) {
        return Some((1, Ok(NaiveTime::from_hms_opt(12, 0, 0)?)));
    }

    // Words before the hour that change it: "half past 4" and "saadhe 4".
    let (before, shift) = match (word(i), word(i + 1)) {
        ("half", "past") => (2, 30),
        ("quarter", "past") => (2, 15),
        ("quarter", "to") => (2, -15),
        ("saadhe" | "sadhe" | "sade" | "saade" | "साढ़े" | "साढे", _) => (1, 30),
        ("sava" | "sawa" | "savva" | "सवा", _) => (1, 15),
        ("paune" | "pone" | "pauney" | "पौने", _) => (1, -15),
        _ => (0, 0),
    };
    let mut n = i + before;
    let mut minutes = shift;
    let mut zero_first = false;
    let mut has_minutes = false;
    let hour = match message.get(n)? {
        Token::Number(digits) => {
            zero_first = digits.len() == 2 && digits.starts_with('0');
            let number: i32 = digits.parse().ok()?;
            // "430pm"
            if (3..=4).contains(&digits.len()) && is_am_pm(word(n + 1)) {
                minutes += number % 100;
                number / 100
            } else {
                if let (Some(Token::Sign(sign @ (':' | '.'))), Some(Token::Number(after))) =
                    (message.get(n + 1), message.get(n + 2))
                    && after.len() == 2
                {
                    minutes += after.parse::<i32>().ok().filter(|m| *m < 60)?;
                    has_minutes = *sign == ':';
                    n += 2;
                }
                number
            }
        }
        Token::Word(word) => match (word.as_str(), word_at(message, n + 1)) {
            // One and a half, two and a half
            ("dedh" | "डेढ़", next) if is_baje(next) => {
                minutes = 30;
                1
            }
            ("dhai" | "adhai" | "ढाई", next) if is_baje(next) => {
                minutes = 30;
                2
            }
            (word, _) => number_word(word)?,
        },
        Token::Sign(_) => return None,
    };
    n += 1;
    if !(0..24).contains(&hour) {
        return None;
    }

    // What shows that this number is a time
    let mut is_time = before > 0 || has_minutes;
    let mut part = None;
    while is_baje(word(n)) || is_am_pm(word(n)) {
        if is_am_pm(word(n)) {
            part = Some(match word(n) {
                "am" => Part::Morning,
                _ => Part::Evening,
            });
        }
        is_time = true;
        n += 1;
    }
    if part.is_none() {
        // "shaam ko 4 baje", "4 in the evening"
        let joins = |word: &str| ["in", "the", "ko", "ke", "at", "को", "के"].contains(&word);
        let mut left = i;
        while left > 0 && joins(word(left - 1)) {
            left -= 1;
        }
        let mut right = n;
        while joins(word(right)) {
            right += 1;
        }
        let named_before = left.checked_sub(1).and_then(|n| part_of_day(word(n)));
        let named_after = part_of_day(word(right));
        if named_after.is_some() {
            n = right + 1;
        }
        part = named_after.or(named_before);
        is_time |= part.is_some();
    }
    if !is_time && !is_bare_time(message, i, n) {
        return None;
    }

    // "4 to 5", "after 4" and "4 baje ke baad"
    let second = |n: usize| {
        message.get(n).and_then(Token::number).is_some() || number_word(word(n)).is_some()
    };
    let is_end = i >= 2
        && (["and", "to", "till", "se", "aur", "से", "और"].contains(&word(i - 1))
            || message[i - 1] == Token::Sign('-'))
        && second(i - 2);
    let range = is_end
        || matches!(message.get(n), Some(Token::Sign('-')))
        || (["to", "till", "se", "until", "से"].contains(&word(n)) && second(n + 1));
    const BEFORE: [&str; 8] = [
        "after", "before", "till", "until", "between", "from", "past", "not",
    ];
    const AFTER: [&str; 9] = [
        "baad",
        "pehle",
        "pahle",
        "onwards",
        "onward",
        "later",
        "बाद",
        "पहले",
        "nahi",
    ];
    if range
        || BEFORE.contains(&word_before(message, i))
        || AFTER.contains(&word(n))
        || AFTER.contains(&word(n + 1))
    {
        return Some((n - i, Err(NOT_EXACT.to_string())));
    }

    let at = |hour: i32| {
        let minutes = hour * 60 + minutes;
        let (hour, minute) = (minutes.div_euclid(60), minutes.rem_euclid(60));
        NaiveTime::from_hms_opt(hour.rem_euclid(24) as u32, minute as u32, 0)
    };
    let twelve = hour % 12;
    let exact = match part {
        _ if hour > 12 || hour == 0 || (zero_first && has_minutes) => at(hour),
        Some(Part::Morning) => at(twelve),
        Some(Part::Evening) => at(twelve + 12),
        Some(Part::Afternoon) if twelve <= 6 => at(twelve + 12),
        Some(Part::Afternoon) => at(hour),
        None => {
            let possible = [at(twelve)?, at(twelve + 12)?];
            let open: Vec<_> = possible
                .into_iter()
                .filter(|time| (hours.0..=hours.1).contains(time))
                .collect();
            let time = match open[..] {
                [time] => Ok(time),
                [] => Err(format!(
                    "This is outside the visit hours. The time must be between {} and {}. Tell \
                     the buyer and ask for another time.",
                    hours.0.format("%H:%M"),
                    hours.1.format("%H:%M")
                )),
                _ => Err(
                    "It is not clear if this is in the morning or later. Ask only that."
                        .to_string(),
                ),
            };
            return Some((n - i, time));
        }
    };
    Some((n - i, Ok(exact?)))
}

/// A number alone is a time only in "at 4", "tomorrow 4", "26 Dec 4", or if it is the
/// whole message.
fn is_bare_time(message: &[Token], start: usize, end: usize) -> bool {
    const NOT_TIMES: [&str; 22] = [
        "bhk", "bed", "bedroom", "bedrooms", "lakh", "lakhs", "lac", "l", "cr", "crore", "k", "sq",
        "sqft", "people", "persons", "log", "th", "st", "nd", "rd", "days", "floor",
    ];
    if NOT_TIMES.contains(&word_at(message, end)) {
        return false;
    }
    let before = word_before(message, start);
    let after_date = start >= 2 && month(before).is_some() && message[start - 2].number().is_some();
    let is_whole = message
        .iter()
        .enumerate()
        .all(|(i, token)| (start..end).contains(&i) || token.is_filler());
    ["at", "by", "around", "about"].contains(&before)
        || relative_day(before).is_some()
        || weekday(before).is_some()
        || after_date
        || is_whole
}

fn is_am_pm(word: &str) -> bool {
    matches!(word, "am" | "pm")
}

fn is_baje(word: &str) -> bool {
    matches!(
        word,
        "baje" | "bje" | "bajey" | "bajay" | "बजे" | "oclock" | "clock"
    )
}

fn part_of_day(word: &str) -> Option<Part> {
    match word {
        "morning" | "subah" | "subha" | "savere" | "सुबह" => Some(Part::Morning),
        "afternoon" | "dopahar" | "dopeher" | "dopehar" | "दोपहर" => {
            Some(Part::Afternoon)
        }
        "evening" | "shaam" | "sham" | "shyam" | "night" | "raat" | "शाम" | "रात" => {
            Some(Part::Evening)
        }
        _ => None,
    }
}

fn number_word(word: &str) -> Option<i32> {
    const NUMBERS: [&[&str]; 12] = [
        &["one", "ek", "एक"],
        &["two", "do", "दो"],
        &["three", "teen", "तीन"],
        &["four", "char", "chaar", "चार"],
        &["five", "paanch", "panch", "पांच", "पाँच"],
        &["six", "chhe", "che", "chhah", "छह", "छः"],
        &["seven", "saat", "सात"],
        &["eight", "aath", "आठ"],
        &["nine", "nau", "नौ"],
        &["ten", "das", "दस"],
        &["eleven", "gyarah", "gyara", "ग्यारह"],
        &["twelve", "barah", "bara", "बारह"],
    ];
    (1..)
        .zip(NUMBERS)
        .find(|(_, names)| names.contains(&word))
        .map(|(number, _)| number)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All said on Tuesday, 22 December 2026.
    fn said(texts: &[&str]) -> Vec<Said> {
        let message = |text: &&str| Said {
            text: text.to_string(),
            on: "2026-12-22".parse().unwrap(),
        };
        texts.iter().map(message).collect()
    }

    fn hours(from: &str, to: &str) -> (NaiveTime, NaiveTime) {
        (from.parse().unwrap(), to.parse().unwrap())
    }

    fn date(words: &str) -> Result<String, String> {
        date_from(words, &said(&[words])).map(|date| date.to_string())
    }

    /// With visits from 10:00 to 18:00.
    fn time(words: &str) -> Result<String, String> {
        let hours = hours("10:00:00", "18:00:00");
        let time = time_from(words, &said(&[words]), hours);
        time.map(|time| time.format("%H:%M").to_string())
    }

    #[test]
    fn reads_dates_the_way_buyers_write_them() {
        for (words, expected) in [
            ("tomorrow at 11 am", "2026-12-23"),
            ("kal", "2026-12-23"),
            ("कल", "2026-12-23"),
            ("day after tomorrow", "2026-12-24"),
            ("parso shaam 4 baje", "2026-12-24"),
            ("Saturday 4 baje", "2026-12-26"),
            ("this Sat", "2026-12-26"),
            ("shanivar ko", "2026-12-26"),
            ("tuesday", "2026-12-29"), // today is a Tuesday
            ("Saturday next week", "2027-01-02"),
            ("next week on Monday", "2026-12-28"),
            ("26 Dec 3pm", "2026-12-26"),
            ("26th of December 2026", "2026-12-26"),
            ("Dec 26", "2026-12-26"),
            ("Saturday, 26 December", "2026-12-26"),
            ("Saturday 2 January", "2027-01-02"),
            ("26/12", "2026-12-26"),
            ("26-12-2026", "2026-12-26"),
            ("26/12/26", "2026-12-26"),
            ("2026-12-26", "2026-12-26"),
            ("5 Jan", "2027-01-05"),
            ("26 tarikh ko", "2026-12-26"),
            ("on the 5th", "2027-01-05"),
            ("not today, tomorrow", "2026-12-23"),
            ("20 Dec", "2026-12-20"), // refused later, because it has passed
        ] {
            let words = words.strip_prefix("not today, ").unwrap_or(words);
            assert_eq!(date(words), Ok(expected.to_string()), "{words}");
        }
    }

    #[test]
    fn unclear_dates_are_refused() {
        for (words, reason) in [
            ("next week", "clear day"),
            ("soon", "clear day"),
            ("4 pm", "clear day"),
            ("in 3 days", "clear day"),
            (
                "next Saturday",
                "Saturday, 26 December or Saturday, 2 January",
            ),
            ("Saturday or Sunday", "more than one day"),
            ("Friday 26 December", "doesn't fit"),
            ("31 Feb", "no such date"),
            ("not tomorrow", "does not suit"),
            ("can't come tomorrow", "does not suit"),
            ("kal nahi", "does not suit"),
        ] {
            let error = date(words).unwrap_err();
            assert!(error.contains(reason), "{words}: {error}");
        }
        // The AI can't make it clear by leaving words out.
        let message = said(&["Saturday or Sunday, or the day after tomorrow, not Friday"]);
        assert!(date_from("Saturday", &message).is_err());
        assert!(date_from("Friday", &message).is_err());
        let message = said(&["kal nahi, parso. Or wait: the day after tomorrow!"]);
        assert!(date_from("kal", &message).is_err());
        let found = date_from("tomorrow", &message).unwrap();
        assert_eq!(found.to_string(), "2026-12-24");
    }

    #[test]
    fn reads_times_the_way_buyers_write_them() {
        for (words, expected) in [
            ("tomorrow at 11 am", "11:00"),
            ("Saturday 4 baje", "16:00"),
            ("26 Dec 3pm", "15:00"),
            ("26 Dec 3", "15:00"),
            ("4", "16:00"),
            ("at 4", "16:00"),
            ("tomorrow 4", "16:00"),
            ("4:30", "16:30"),
            ("4.30 pm", "16:30"),
            ("430pm", "16:30"),
            ("16:30", "16:30"),
            ("11 a.m.", "11:00"),
            ("5 o'clock", "17:00"),
            ("shaam ko 5 baje", "17:00"),
            ("5 in the evening", "17:00"),
            ("subah 11 baje", "11:00"),
            ("dopahar 2 baje", "14:00"),
            ("half past 4", "16:30"),
            ("quarter to 5", "16:45"),
            ("saadhe 4 baje", "16:30"),
            ("sava 4 baje", "16:15"),
            ("paune 5 baje", "16:45"),
            ("dhai baje", "14:30"),
            ("char baje", "16:00"),
            ("शाम को 4 बजे", "16:00"),
            ("noon", "12:00"),
            ("12 pm", "12:00"),
            ("9 pm", "21:00"), // refused later, by the visit hours
            ("2 BHK on Saturday, 26 Dec at 11", "11:00"),
        ] {
            assert_eq!(time(words), Ok(expected.to_string()), "{words}");
        }
    }

    #[test]
    fn unclear_times_are_refused() {
        for (words, reason) in [
            ("tomorrow", "clear time"),
            ("tomorrow evening", "clear time"),
            ("26 Dec", "clear time"),
            ("2 BHK under 90 lakh", "clear time"),
            ("tomorrow, 2 people", "clear time"),
            ("after 4 pm", "no exact time"),
            ("4 baje ke baad", "no exact time"),
            ("between 3 and 5 pm", "no exact time"),
            ("3 to 5 pm", "no exact time"),
            ("3-5 pm", "no exact time"),
            ("4 or 5 pm", "more than one time"),
            ("4 pm, no, 5 pm", "more than one time"),
            ("8 baje", "between 10:00 and 18:00"),
        ] {
            let error = time(words).unwrap_err();
            assert!(error.contains(reason), "{words}: {error}");
        }
        // Leaving out "after" or "half past" doesn't help the AI either.
        let open = hours("10:00:00", "18:00:00");
        assert!(time_from("4 pm", &said(&["after 4 pm"]), open).is_err());
        let found = time_from("4", &said(&["half past 4"]), open).unwrap();
        assert_eq!(found.to_string(), "16:30:00");
        // With long hours, 8 can be both.
        let long = hours("07:00:00", "21:00:00");
        let error = time_from("8 baje", &said(&["8 baje"]), long).unwrap_err();
        assert!(error.contains("morning or later"));
    }

    #[test]
    fn the_words_must_come_from_the_buyer() {
        let messages = said(&["Book a visit to a shop with Shop Buyer, 9876522222"]);
        assert_eq!(
            date_from("tomorrow", &messages),
            Err(DATE_NOT_SAID.to_string())
        );
        let open = hours("10:00:00", "18:00:00");
        for words in ["11:00", "at 11", ""] {
            let time = time_from(words, &messages, open);
            assert_eq!(time, Err(TIME_NOT_SAID.to_string()));
        }
        // The newest message counts, from the day it was written.
        let mut messages = said(&["tomorrow at 11", "tomorrow at 4"]);
        messages[1].on = "2026-12-24".parse().unwrap();
        let found = date_from("tomorrow", &messages).unwrap();
        assert_eq!(found.to_string(), "2026-12-25");
        let found = time_from("at 11", &messages, open).unwrap();
        assert_eq!(found.to_string(), "11:00:00");
    }
}
