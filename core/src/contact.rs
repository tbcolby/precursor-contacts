//! Contact records, search and sorting.
//!
//! Each contact is its own PDDB key (`c.<16 hex>`, random), so a contact lives
//! in exactly one basis, deleting it deletes its key, and there is no separate
//! index or id counter that can be lost and collide with existing records.

use core::cmp::Ordering;
use core::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::entropy::{Entropy, EntropyError};

/// Bump when the format changes. Records with a newer version are counted as
/// unreadable and never rewritten.
pub const RECORD_VERSION: u32 = 1;
pub const KEY_PREFIX: &str = "c.";

pub const MAX_NAME: usize = 40;
pub const MAX_PHONE: usize = 20;
pub const MAX_EMAIL: usize = 60;
pub const MAX_NOTES: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Category {
    Personal,
    Work,
    Family,
    Other,
}

impl Category {
    pub const ALL: [Category; 4] = [Category::Personal, Category::Work, Category::Family, Category::Other];

    pub fn label(self) -> &'static str {
        match self {
            Category::Personal => "Personal",
            Category::Work => "Work",
            Category::Family => "Family",
            Category::Other => "Other",
        }
    }

    pub fn next(self) -> Category {
        match self {
            Category::Personal => Category::Work,
            Category::Work => Category::Family,
            Category::Family => Category::Other,
            Category::Other => Category::Personal,
        }
    }

    pub fn prev(self) -> Category {
        match self {
            Category::Personal => Category::Other,
            Category::Work => Category::Personal,
            Category::Family => Category::Work,
            Category::Other => Category::Family,
        }
    }
}

/// One contact as stored.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub version: u32,
    pub name: String,
    pub phone: String,
    pub email: String,
    pub notes: String,
    pub category: Category,
    /// `16 Jan`, or empty. Missing in records from before 0.3.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub birthday: String,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub favorite: bool,
    /// The day you last talked, counted from 1970. 0: not marked.
    #[serde(default, skip_serializing_if = "never")]
    pub talked: u32,
}

fn never(day: &u32) -> bool { *day == 0 }

/// Personal data: `Debug` shows only the shape, so a stray `{:?}` in a log
/// line can't leak who is in the address book.
impl fmt::Debug for Contact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Contact {{ {:?}, <{} name chars redacted> }}", self.category, self.name.chars().count())
    }
}

impl Drop for Contact {
    fn drop(&mut self) {
        self.name.zeroize();
        self.phone.zeroize();
        self.email.zeroize();
        self.notes.zeroize();
        self.birthday.zeroize();
    }
}

impl Default for Contact {
    fn default() -> Self { Contact::new() }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    Unparsable,
    NewerVersion(u32),
}

/// Lowercase for comparison (Unicode-aware, so "Émile" matches "émile").
fn fold(s: &str) -> String { s.to_lowercase() }

impl Contact {
    pub fn new() -> Self {
        Contact {
            version: RECORD_VERSION,
            name: String::new(),
            phone: String::new(),
            email: String::new(),
            notes: String::new(),
            category: Category::Personal,
            birthday: String::new(),
            favorite: false,
            talked: 0,
        }
    }

    /// Parse stored bytes. A parse failure is an error, never "empty": the
    /// caller leaves the record alone instead of overwriting it.
    pub fn parse(bytes: &[u8]) -> Result<Contact, RecordError> {
        #[derive(Deserialize)]
        struct V {
            version: u32,
        }
        // The record at the start, whatever stale bytes follow it.
        fn first<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, RecordError> {
            match serde_json::Deserializer::from_slice(bytes).into_iter::<T>().next() {
                Some(Ok(t)) => Ok(t),
                _ => Err(RecordError::Unparsable),
            }
        }
        let v: V = first(bytes)?;
        if v.version > RECORD_VERSION {
            return Err(RecordError::NewerVersion(v.version));
        }
        first(bytes)
    }

    /// Case-insensitive substring match on every text field. A
    /// number matches a phone however either is spaced or punctuated.
    /// An empty query matches everything.
    pub fn matches(&self, query: &str) -> bool {
        let q = fold(query.trim());
        if q.is_empty() {
            return true;
        }
        let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
        let number = !q.chars().any(|c| c.is_alphabetic() || c == '@') && !digits(&q).is_empty();
        if number && digits(&self.phone).contains(&digits(&q)) {
            return true;
        }
        [&self.name, &self.phone, &self.email, &self.notes, &self.birthday].iter().any(|f| fold(f).contains(&q))
    }
}

/// Name order shared by both sort modes: case-insensitive, then exact as a
/// tie-break so the order is total and stable across reloads.
pub fn cmp_name(a: &Contact, b: &Contact) -> Ordering { fold(&a.name).cmp(&fold(&b.name)).then_with(|| a.name.cmp(&b.name)) }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Alpha,
    ByCategory,
}

impl SortMode {
    pub fn toggle(self) -> SortMode {
        match self {
            SortMode::Alpha => SortMode::ByCategory,
            SortMode::ByCategory => SortMode::Alpha,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Alpha => "A-Z",
            SortMode::ByCategory => "Category",
        }
    }

    pub fn cmp(self, a: &Contact, b: &Contact) -> Ordering {
        match self {
            // Favorites come first.
            SortMode::Alpha => b.favorite.cmp(&a.favorite).then_with(|| cmp_name(a, b)),
            SortMode::ByCategory => a.category.cmp(&b.category).then_with(|| cmp_name(a, b)),
        }
    }
}

/// True for PDDB key names this app wrote.
pub fn is_record_key(name: &str) -> bool {
    name.len() == KEY_PREFIX.len() + 16
        && name.starts_with(KEY_PREFIX)
        && name[KEY_PREFIX.len()..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// A fresh random key name for a new contact.
pub fn new_key<E: Entropy + ?Sized>(e: &mut E) -> Result<String, EntropyError> {
    let hi = e.try_u32()?;
    let lo = e.try_u32()?;
    Ok(format!("{KEY_PREFIX}{hi:08x}{lo:08x}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entropy::testing::*;

    fn c(name: &str, cat: Category) -> Contact {
        let mut x = Contact::new();
        x.name = name.into();
        x.category = cat;
        x
    }

    #[test]
    fn roundtrip() {
        let mut a = c("Ada Lovelace", Category::Work);
        a.phone = "+44 20 7946 0000".into();
        a.notes = "Analytical engine".into();
        let j = serde_json::to_vec(&a).unwrap();
        assert_eq!(Contact::parse(&j).unwrap(), a);
    }

    #[test]
    fn corrupt_is_an_error_not_skipped_silently() {
        // Regression: a shorter in-place rewrite (set_len missing) left a stale
        // tail and load_all_contacts skipped the record without a word. The
        // contact before the tail is whole.
        let mut j = serde_json::to_vec(&c("Bob", Category::Other)).unwrap();
        j.extend_from_slice(b"nal\"}");
        assert_eq!(Contact::parse(&j).unwrap().name, "Bob");
        assert_eq!(Contact::parse(&j[..j.len() - 6]), Err(RecordError::Unparsable));
        assert_eq!(Contact::parse(br#"{"version":4}"#), Err(RecordError::NewerVersion(4)));
    }

    #[test]
    fn debug_does_not_leak() {
        let mut a = c("Ada Lovelace", Category::Work);
        a.phone = "5551234".into();
        let s = format!("{a:?}");
        assert!(!s.contains("Ada") && !s.contains("5551234"), "{}", s);
    }

    #[test]
    fn search_covers_all_fields_case_insensitively() {
        let mut a = c("Grace Hopper", Category::Work);
        a.phone = "555-0101".into();
        a.email = "grace@navy.mil".into();
        a.notes = "COBOL".into();
        assert!(a.matches(""));
        assert!(a.matches("hopper"));
        assert!(a.matches("GRACE"));
        assert!(a.matches("0101"));
        assert!(a.matches("navy"));
        assert!(a.matches("cobol"));
        assert!(!a.matches("lovelace"));
        assert!(c("Émile", Category::Other).matches("émi"));
        // A query starting with q is an ordinary query (regression: q exited search).
        assert!(c("Quentin", Category::Other).matches("q"));
    }

    #[test]
    fn both_sorts_share_case_insensitive_name_order() {
        // Regression: category sort used case-sensitive name order.
        let mut v = vec![c("bob", Category::Work), c("Alice", Category::Work), c("carol", Category::Personal)];
        v.sort_by(|a, b| SortMode::Alpha.cmp(a, b));
        let names: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Alice", "bob", "carol"]);
        v.sort_by(|a, b| SortMode::ByCategory.cmp(a, b));
        let names: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["carol", "Alice", "bob"]);
    }

    #[test]
    fn category_cycles() {
        for cat in Category::ALL {
            assert_eq!(cat.next().prev(), cat);
        }
        assert_eq!(Category::Other.next(), Category::Personal);
    }

    #[test]
    fn keys() {
        let k = new_key(&mut Seq(vec![1, 0xabcdef01], 0)).unwrap();
        assert_eq!(k, "c.00000001abcdef01");
        assert!(is_record_key(&k));
        assert!(!is_record_key("contact.1"));
        assert!(!is_record_key("index"));
        assert!(new_key(&mut Broken).is_err());
    }

    #[test]
    fn numbers_are_found_however_they_are_written() {
        let mut c = Contact::new();
        c.name = "Ada".into();
        c.phone = "+1 (555) 010-1234".into();
        for q in ["5550101234", "555-010", "010 1234", "+1555", "(555)"] {
            assert!(c.matches(q), "{q}");
        }
        for q in ["5559", "ada5", "x555"] {
            assert!(!c.matches(q), "{q}");
        }
    }

    #[test]
    fn older_records_open_and_are_written_the_same() {
        let old = br#"{"version":1,"name":"Ada","phone":"1","email":"","notes":"","category":"Work"}"#;
        let mut c = Contact::parse(old).unwrap();
        assert_eq!(serde_json::to_vec(&c).unwrap(), old);
        c.birthday = "29 Feb".into();
        c.favorite = true;
        c.talked = 20_810;
        let mut bytes = serde_json::to_vec(&c).unwrap();
        bytes.extend_from_slice(b"stale\"}");
        assert!(Contact::parse(&bytes).unwrap() == c);
        for i in 0..bytes.len() {
            let _ = Contact::parse(&bytes[..i]);
            for bad in 0..=255 {
                let mut b = bytes.clone();
                b[i] = bad;
                let _ = Contact::parse(&b);
            }
        }
    }
}
