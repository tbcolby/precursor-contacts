//! Birthdays: a day and a month, no year, and how long until the next one.

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
/// February has 29: someone born on it has a birthday too.
const DAYS: [u16; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
const MS_PER_DAY: u64 = 86_400_000;

/// Read `16 Jan`, `jan 16`, `16 january` or `16. Jan`: day and month, 1-based.
pub fn parse(s: &str) -> Option<(u8, u8)> {
    let lower = s.to_lowercase();
    let mut words = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let (a, b) = (words.next()?, words.next()?);
    if words.next().is_some() {
        return None;
    }
    let (day, month) = if a.starts_with(|c: char| c.is_ascii_digit()) { (a, b) } else { (b, a) };
    let day: u16 = day.trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()?;
    let long = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let m = long.iter().position(|name| month.len() >= 3 && name.starts_with(month))?;
    (1..=DAYS[m]).contains(&day).then_some((day as u8, m as u8 + 1))
}

/// The way a birthday is stored and shown.
pub fn format((day, month): (u8, u8)) -> String { format!("{day} {}", MONTHS[(month as usize).clamp(1, 12) - 1]) }

fn is_leap(y: u64) -> bool { (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 }

/// Day of the year from 0. 29 February in a common year is 1 March.
fn day_of_year(leap: bool, (day, month): (u8, u8)) -> u32 {
    let before: u16 = DAYS[..month as usize - 1].iter().sum();
    let n = before as u32 + day as u32 - 1;
    if month > 2 && !leap {
        n - 1
    } else {
        n
    }
}

/// Year and day of the year (from 0) for local milliseconds since 1970.
fn today(ms: u64) -> (u64, u32) {
    // Whole 400-year cycles first, so an absurd clock doesn't loop for long.
    let days = ms / MS_PER_DAY;
    let (mut year, mut left) = (1970 + days / 146_097 * 400, days % 146_097);
    loop {
        let len = if is_leap(year) { 366 } else { 365 };
        if left < len {
            return (year, left as u32);
        }
        left -= len;
        year += 1;
    }
}

/// Day and month at `ms` local time: the birthday of someone born that day.
pub fn date_of(ms: u64) -> (u8, u8) {
    let (year, mut left) = today(ms);
    for (m, len) in DAYS.iter().enumerate() {
        let len = *len as u32 - u32::from(m == 1 && !is_leap(year));
        if left < len {
            return (left as u8 + 1, m as u8 + 1);
        }
        left -= len;
    }
    (31, 12)
}

/// Days until the next `birthday`: 0 is today.
pub fn days_until(birthday: (u8, u8), now_ms: u64) -> u32 {
    let (year, now) = today(now_ms);
    let this = day_of_year(is_leap(year), birthday);
    if this >= now {
        return this - now;
    }
    let len = if is_leap(year) { 366 } else { 365 };
    len - now + day_of_year(is_leap(year + 1), birthday)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_in_many_ways() {
        for s in ["16 Jan", "jan 16", " 16. january ", "16-JAN", "Jan 16th"] {
            assert_eq!(parse(s), Some((16, 1)), "{s:?}");
        }
        assert_eq!(parse("29 feb"), Some((29, 2)));
        for s in ["", "16", "jan", "30 Feb", "0 Jan", "32 Dec", "16 ja", "16 01", "16 Jan 1990", "99999999 Jan", "é ü", "16 Janx"] {
            assert_eq!(parse(s), None, "{s:?}");
        }
        for m in 1..=12 {
            for d in 1..=DAYS[m as usize - 1] as u8 {
                assert_eq!(parse(&format((d, m))), Some((d, m)));
            }
        }
    }

    /// Against a calendar walked a day at a time, 1970 to 2110.
    #[test]
    fn days_until_matches_a_walked_calendar() {
        let mut dates = Vec::new();
        for y in 1970..=2110u64 {
            for m in 1..=12u8 {
                for d in 1..=DAYS[m as usize - 1] as u8 {
                    if (d, m) != (29, 2) || is_leap(y) {
                        dates.push((y, d, m));
                    }
                }
            }
        }
        for (n, x) in dates.iter().enumerate() {
            assert_eq!(date_of(n as u64 * MS_PER_DAY + 7), (x.1, x.2));
        }
        for (n, _) in dates.iter().enumerate().take(dates.len() - 400).step_by(3) {
            for b in [(1, 1), (28, 2), (1, 3), (31, 12), (16, 7)] {
                let slow = dates[n..].iter().position(|x| (x.1, x.2) == b).unwrap();
                assert_eq!(days_until(b, n as u64 * MS_PER_DAY + 5) as usize, slow, "{b:?} from {:?}", dates[n]);
            }
            // 29 February: the day itself, or 1 March in other years.
            let slow = dates[n..].iter().position(|&(y, d, m)| (d, m) == if is_leap(y) { (29, 2) } else { (1, 3) }).unwrap();
            assert_eq!(days_until((29, 2), n as u64 * MS_PER_DAY) as usize, slow, "from {:?}", dates[n]);
        }
        days_until((29, 2), u64::MAX);
    }
}
