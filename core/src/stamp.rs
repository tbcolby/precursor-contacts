//! Every card has a stamp, drawn from the name: the same name always gets the
//! same one. And when you last talked, for the postmark.

pub const SIZE: usize = 9;

/// The picture on the stamp: rows of `SIZE` cells, the same left and right.
pub fn picture(name: &str) -> [[bool; SIZE]; SIZE] {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in name.trim().to_lowercase().bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    let mut cells = [[false; SIZE]; SIZE];
    let half = SIZE / 2;
    // Try until it is neither nearly empty nor nearly full.
    for _ in 0..16 {
        for row in &mut cells {
            for x in 0..=half {
                h ^= h << 13;
                h ^= h >> 7;
                h ^= h << 17;
                let on = (h >> 32) % 2 == 0;
                row[x] = on;
                row[SIZE - 1 - x] = on;
            }
        }
        let n = cells.iter().flatten().filter(|c| **c).count();
        if (32..=48).contains(&n) {
            break;
        }
    }
    cells
}

/// Day `days` after 1 January 1970, like "23 Dec".
pub fn date(days: u32) -> String { crate::birthday::format(crate::birthday::date_of(u64::from(days) * 86_400_000)) }

/// How long ago `then` was, in words. A clock set back counts as today.
pub fn ago(then: u32, today: u32) -> String {
    let n = today.saturating_sub(then);
    let (n, unit) = match n {
        0 => return "today".into(),
        1 => return "yesterday".into(),
        2..=13 => (n, "days"),
        14..=59 => (n / 7, "weeks"),
        60..=729 => (n / 30, "months"),
        _ => (n / 365, "years"),
    };
    format!("{n} {unit} ago")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_the_same_every_time_and_not_blank() {
        for i in 0..2000 {
            let name = format!("Person {i}");
            let p = picture(&name);
            assert_eq!(p, picture(&format!(" {} ", name.to_uppercase())));
            let n = p.iter().flatten().filter(|c| **c).count();
            assert!((20..=62).contains(&n), "{name}: {n}");
            assert!(p.iter().all(|r| (0..SIZE).all(|x| r[x] == r[SIZE - 1 - x])));
        }
        assert_ne!(picture("Ada"), picture("Otto"));
        picture("");
    }

    #[test]
    fn how_long_ago() {
        for (n, s) in [(0, "today"), (1, "yesterday"), (5, "5 days ago"), (14, "2 weeks ago"), (59, "8 weeks ago"), (60, "2 months ago"), (729, "24 months ago"), (730, "2 years ago")] {
            assert_eq!(ago(20_000, 20_000 + n), s);
        }
        assert_eq!(ago(20_000, 19_000), "today");
        assert_eq!(ago(0, u32::MAX), "11767033 years ago");
        assert_eq!(date(20_810), "23 Dec");
    }
}
