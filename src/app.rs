//! Drawing, storage and TRNG plumbing for Contact Book. All decisions are
//! made by `contacts_core::Ui`; this file maps keys to it, carries out its
//! effects, and draws its state.

use contacts_core::birthday;
use contacts_core::contact::is_record_key;
use contacts_core::stamp;
use contacts_core::{Contact, SortMode, Effect, Entropy, EntropyError, Entry, Field, Input, Screen, Ui};

use gam::menu::{PixelColor, Point};
use gam::GlyphStyle;
use precursor_appkit::keys::Key;
use precursor_appkit::layout::ListState;
use precursor_appkit::rng::Trng;
use precursor_appkit::screen::{Screen as Canvas, MARGIN};
use precursor_appkit::store::Store;
use zeroize::Zeroizing;

/// PDDB dictionary. One key per contact (`c.<16 hex>`).
pub const DICT: &str = "contacts.data";

#[derive(PartialEq, Eq)]
pub enum Action {
    Stay,
    Leave,
}

/// The hardware TRNG as a fallible core entropy source (used only to name
/// new contact records). An IPC error means the contact isn't saved.
struct TrngSource<'a>(&'a Trng);

impl Entropy for TrngSource<'_> {
    fn try_u32(&mut self) -> Result<u32, EntropyError> { self.0.try_u32().map_err(|_| EntropyError) }
}

fn to_input(key: Key) -> Input {
    match key {
        Key::Up => Input::Up,
        Key::Down => Input::Down,
        Key::Left => Input::Left,
        Key::Right => Input::Right,
        Key::Enter => Input::Enter,
        Key::Backspace => Input::Backspace,
        Key::F(n) => Input::F(n),
        Key::Char(c) => Input::Char(c),
    }
}

/// Said where the empty list would be.
const UNLISTED: &str = "Couldn't read your contacts just now. Nothing was changed. Leave the app and open it again.";

pub struct App {
    /// The records couldn't be listed, which is not the same as there being none.
    unlisted: bool,
    canvas: Canvas,
    store: Store,
    trng: Trng,
    clock: llio::LocalTime,
    ui: Ui,
    list: ListState,
    birthday_list: ListState,
    visible_rows: usize,
}

/// How wide and high a stamp is.
const STAMP: isize = 66;

/// `Store::write_bytes` deletes the old record first, so a write that fails
/// (a full store) would lose it. Put the old one back if that happens.
fn write_or_restore(store: &Store, key: &str, bytes: &[u8]) -> std::io::Result<()> {
    let old = store.read_bytes(key)?.map(Zeroizing::new);
    store.write_bytes(key, bytes).inspect_err(|_| {
        if let Some(old) = old {
            store.write_bytes(key, &old).ok();
        }
    })
}

fn ellipsize(s: &str, most: usize) -> String {
    if s.chars().count() <= most {
        return s.into();
    }
    s.chars().take(most - 1).chain(['…']).collect()
}

fn when(days: u32) -> String {
    match days {
        0 => "today".into(),
        1 => "tomorrow".into(),
        n => format!("in {n} days"),
    }
}

const HELP: &str = "The list
Enter open the card
N new contact
S or / search
Left and Right jump by letter
F favorite: at the top, marked *
B birthdays, soonest first
O sort by name or category
D delete
Backspace or F4 leave

A card
T you talked today: a postmark
E edit, F favorite, D delete
Up and Down show the others

The form
Up and Down choose a line
F2 saves, F4 leaves it";

impl App {
    pub fn new(xns: &xous_names::XousNames, canvas: Canvas, store: Store) -> Self {
        let trng = Trng::new(xns).expect("can't connect to TRNG");
        let mut app = Self {
            unlisted: false,
            canvas,
            store,
            trng,
            clock: llio::LocalTime::new(),
            ui: Ui::new(),
            list: ListState::default(),
            birthday_list: ListState::default(),
            visible_rows: 1,
        };
        app.ui.now = app.clock.get_local_time_ms();
        app.reload();
        app
    }

    pub fn screen(&self) -> &Canvas { &self.canvas }

    /// (Re)load all contacts. Runs at start and whenever a basis is locked or
    /// unlocked, so contacts from a just-locked basis leave memory and screen,
    /// and contacts in a just-unlocked basis appear. Unreadable records are
    /// counted and never rewritten.
    pub fn reload(&mut self) {
        self.unlisted = false;
        let mut entries = Vec::new();
        let mut unreadable = 0;
        match self.store.keys() {
            Ok(names) => {
                for name in names.into_iter().filter(|n| is_record_key(n)) {
                    match self.store.read_bytes(&name) {
                        Ok(Some(bytes)) => {
                            let bytes = Zeroizing::new(bytes);
                            match Contact::parse(&bytes) {
                                Ok(contact) => {
                                    let basis = self.store.basis_of(&name).ok().flatten();
                                    entries.push(Entry { key: name, contact, basis });
                                }
                                Err(e) => {
                                    log::warn!("record {} unreadable: {:?}", name, e);
                                    unreadable += 1;
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            log::warn!("couldn't read {}: {:?}", name, e.kind());
                            unreadable += 1;
                        }
                    }
                }
            }
            Err(e) => {
                log::error!("couldn't list keys: {:?}", e.kind());
                self.unlisted = true;
            }
        }
        self.ui.set_entries(entries, unreadable);
        if self.unlisted {
            self.ui.status.clear();
        }
        self.draw();
    }

    pub fn on_key(&mut self, key: Key) -> Action {
        match self.ui.on_key(to_input(key), &mut TrngSource(&self.trng)) {
            Effect::None => {}
            Effect::Leave => return Action::Leave,
            Effect::Save(key, contact) => self.save(key, contact),
            Effect::Delete(key) => match self.store.delete(&key) {
                Ok(()) => self.ui.on_deleted(&key),
                Err(e) => {
                    log::error!("delete failed: {:?}", e.kind());
                    self.ui.on_delete_failed(&e.kind().to_string());
                }
            },
        }
        Action::Stay
    }

    /// Write one contact. An existing contact is rewritten in its own basis
    /// (appkit Store deletes and recreates the key there); a new one goes to
    /// the most recently unlocked basis.
    fn save(&mut self, key: String, contact: Contact) {
        let bytes = match serde_json::to_vec(&contact) {
            Ok(b) => Zeroizing::new(b),
            Err(_) => {
                self.ui.on_save_failed("encoding");
                return;
            }
        };
        match write_or_restore(&self.store, &key, &bytes) {
            Ok(()) => {
                let basis = self.store.basis_of(&key).ok().flatten();
                self.ui.on_saved(key, contact, basis);
            }
            Err(e) => {
                log::error!("save failed: {:?}", e.kind());
                self.ui.on_save_failed("storage is full or failing");
            }
        }
    }

    /// The day may have changed.
    pub fn on_foreground(&mut self) {
        self.ui.now = self.clock.get_local_time_ms();
        self.canvas.refresh_size();
        if self.unlisted {
            self.reload();
            return;
        }
        self.draw();
    }

    fn footer_and_status(&self, hint: &str) -> isize {
        let bottom = self.canvas.footer(hint);
        if self.ui.status.is_empty() {
            return bottom;
        }
        let h = self.canvas.line_height(GlyphStyle::Small);
        self.canvas.text(bottom - h, GlyphStyle::Small, &self.ui.status);
        bottom - h
    }

    /// Wrapped text in a box from `y` to `bottom`. Returns the next free y.
    fn para(&self, y: isize, bottom: isize, style: GlyphStyle, text: &str) -> isize {
        if y >= bottom {
            return y;
        }
        let w = self.canvas.size().x;
        y + self.canvas.text_in(Point::new(MARGIN, y), Point::new(w - MARGIN, bottom), style, text) + 4
    }

    pub fn draw(&mut self) {
        self.canvas.clear();
        match self.ui.screen {
            Screen::List => self.draw_list("Enter open · N new · S search · B birthdays · H help"),
            Screen::Search => self.draw_search(),
            Screen::View => self.draw_view(),
            Screen::Edit => self.draw_edit(),
            Screen::ConfirmDelete => self.draw_confirm_delete(),
            Screen::ConfirmDiscard => self.draw_confirm_discard(),
            Screen::Birthdays => self.draw_birthdays(),
            Screen::Help => {
                let top = self.canvas.header("Help");
                let bottom = self.canvas.footer("Any key: close");
                self.para(top, bottom, GlyphStyle::Regular, HELP);
            }
        }
        self.canvas.flush();
    }

    fn draw_contacts(&mut self, top: isize, bottom: isize) {
        let n = self.ui.filtered.len();
        if n == 0 {
            let msg = if self.unlisted { UNLISTED } else if self.ui.entries.is_empty() { "No contacts yet. Press N to add one." } else { "No matches." };
            self.para(top + 10, bottom, GlyphStyle::Regular, msg);
            return;
        }
        let row_h = self.canvas.line_height(GlyphStyle::Regular) + 4;
        let by_category = self.ui.sort == SortMode::ByCategory;
        let name = |c: &Contact| if c.favorite { format!("* {}", c.name) } else { c.name.clone() };
        let names = Zeroizing::new(self.ui.filtered.iter().map(|&i| name(&self.ui.entries[i].contact)).collect::<Vec<String>>());
        self.list.selected = self.ui.cursor;
        self.list.clamp(n, self.visible_rows);
        self.visible_rows = self.canvas.list(top, bottom, names.as_slice(), &self.list).max(1);
        // The number at the right, or the category when sorted by it.
        for (row, i) in self.list.visible_range(n, self.visible_rows).enumerate() {
            let c = &self.ui.entries[self.ui.filtered[i]].contact;
            let text = if by_category { c.category.label() } else { c.phone.as_str() };
            if c.name.chars().count() + text.chars().count() <= if c.favorite { 34 } else { 36 } {
                self.right(top + row as isize * row_h + 2, n > self.visible_rows, text);
            }
        }
    }

    /// Text at the right of a row, clear of the arrows a long list has there.
    fn right(&self, y: isize, long: bool, text: &str) {
        let x = self.canvas.size().x - if long { 22 } else { MARGIN + 4 };
        self.canvas.text_right(Point::new(x, y), 180, GlyphStyle::Regular, text);
    }

    fn draw_list(&mut self, hint: &str) {
        let mut top = self.canvas.header(&format!("Contacts ({}) · {}", self.ui.entries.len(), self.ui.sort.label()));
        let mut bottom = self.footer_and_status(hint);
        let small = self.canvas.line_height(GlyphStyle::Small);
        if !self.ui.query.is_empty() {
            let q = Zeroizing::new(format!("Filter \"{}\": {} found · Backspace clears", self.ui.query, self.ui.filtered.len()));
            top += self.canvas.text(top, GlyphStyle::Small, &q);
        }
        if self.ui.unreadable > 0 {
            self.canvas.text(bottom - small, GlyphStyle::Small, &format!("Couldn't read {} saved contacts. They were left alone.", self.ui.unreadable));
            bottom -= small;
        }
        // Whose birthday it is, or will be within the week.
        if self.ui.now.is_some() && self.ui.query.is_empty() {
            let soon = self.ui.birthdays();
            if let Some((days, e)) = soon.first().filter(|b| b.0 <= 7) {
                let more = soon.iter().filter(|b| b.0 <= 7).count() - 1;
                let and = if more > 0 { format!(" (B: {more} more)") } else { String::new() };
                let text = Zeroizing::new(format!("Birthday {}: {}{and}", when(*days), e.contact.name));
                self.canvas.text(bottom - small, GlyphStyle::Small, &text);
                bottom -= small;
            }
        }
        if let Some(e) = self.ui.hello().filter(|_| self.ui.query.is_empty()) {
            let text = Zeroizing::new(format!("Say hello to {}? You talked {}.", e.contact.name, stamp::ago(e.contact.talked, self.ui.today().unwrap_or(0))));
            self.canvas.text(bottom - small, GlyphStyle::Small, &text);
            bottom -= small;
        }
        if self.unlisted {
            self.para(top + 10, bottom, GlyphStyle::Regular, UNLISTED);
            return;
        }
        if self.ui.entries.is_empty() {
            self.blank_card(top, bottom);
            return;
        }
        bottom = self.draw_peek(bottom);
        self.draw_contacts(top, bottom);
    }

    /// Nobody yet: a card waiting for a name.
    fn blank_card(&self, top: isize, bottom: isize) {
        let w = self.canvas.size().x;
        let (l, r, t) = (MARGIN + 24, w - MARGIN - 24, top + 70);
        self.canvas.frame(Point::new(l, t), Point::new(r, t + 150), 2);
        self.stamp(Point::new(r - STAMP - 12, t + 12), "a new friend");
        let rules = (0..3).map(|i| (Point::new(l + 16, t + 100 + i * 16), Point::new(l + 130 - i * 20, t + 100 + i * 16)));
        self.canvas.fill_rects(rules, PixelColor::Dark);
        let h = self.canvas.line_height(GlyphStyle::Regular);
        for (i, text) in ["No contacts yet.", "Press N to write the first card."].iter().enumerate() {
            let y = t + 170 + i as isize * (h + 2);
            if y + h < bottom {
                self.canvas.text_centered(Point::new(MARGIN, y), Point::new(w - MARGIN, y + h), GlyphStyle::Regular, text);
            }
        }
    }

    /// The chosen contact below the list, so a number is there without opening it.
    fn draw_peek(&self, bottom: isize) -> isize {
        let Some(e) = self.ui.selected() else { return bottom };
        let c = &e.contact;
        let w = self.canvas.size().x;
        let top = bottom - STAMP - 16;
        self.canvas.line(Point::new(MARGIN, top), Point::new(w - MARGIN, top));
        self.stamp(Point::new(MARGIN + 2, top + 8), &c.name);
        let left = MARGIN + STAMP + 14;
        let (reg, small) = (self.canvas.line_height(GlyphStyle::Regular), self.canvas.line_height(GlyphStyle::Small));
        let mut y = top + 8;
        let talked = match self.ui.today() {
            Some(today) if c.talked > 0 => format!("You talked {}", stamp::ago(c.talked, today)),
            _ => String::new(),
        };
        let email = Zeroizing::new(ellipsize(&c.email, 38));
        let name = Zeroizing::new(ellipsize(&c.name, 26));
        for (style, h, text) in [(GlyphStyle::Bold, reg, &*name), (GlyphStyle::Regular, reg, &c.phone), (GlyphStyle::Small, small, &*email), (GlyphStyle::Small, small, &talked)] {
            if !text.is_empty() {
                self.canvas.text_in(Point::new(left, y), Point::new(w - MARGIN, y + h), style, text);
                y += h + 1;
            }
        }
        top - 2
    }

    fn draw_birthdays(&mut self) {
        let top = self.canvas.header("Birthdays");
        let bottom = self.footer_and_status("Enter open · ↑↓ move · F4 back");
        let rows: Vec<(String, String)> = self
            .ui
            .birthdays()
            .iter()
            .map(|(days, e)| {
                let name = e.contact.name.as_str();
                let label = if self.ui.now.is_some() { format!("{name}, {}", when(*days)) } else { name.to_string() };
                (label, birthday::parse(&e.contact.birthday).map_or(String::new(), birthday::format))
            })
            .collect();
        if rows.is_empty() {
            self.para(top + 10, bottom, GlyphStyle::Regular, "No birthdays yet. Open a contact, press E and fill in Birthday, like 16 Jan.");
            return;
        }
        let top = self.year(top);
        let labels: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        self.birthday_list.selected = self.ui.birthday_cursor.min(rows.len() - 1);
        let row_h = self.canvas.line_height(GlyphStyle::Regular) + 4;
        let visible = ((bottom - top) / row_h).max(1) as usize;
        self.birthday_list.clamp(rows.len(), visible);
        let visible = self.canvas.list(top, bottom, &labels, &self.birthday_list).max(1);
        for (row, i) in self.birthday_list.visible_range(rows.len(), visible).enumerate() {
            if rows[i].0.chars().count() <= 34 {
                self.right(top + row as isize * row_h + 2, rows.len() > visible, &rows[i].1);
            }
        }
    }

    /// The year as twelve columns with a candle for each birthday.
    fn year(&self, top: isize) -> isize {
        let small = self.canvas.line_height(GlyphStyle::Small);
        let w = self.canvas.size().x;
        let col = (w - 2 * MARGIN) / 12;
        let base = top + 58;
        let mut n = [0isize; 12];
        for (_, e) in self.ui.birthdays() {
            if let Some((_, m)) = birthday::parse(&e.contact.birthday) {
                n[m as usize - 1] += 1;
            }
        }
        let this = self.ui.now.map(|ms| birthday::date_of(ms).1 as usize - 1);
        let mut rects = vec![(Point::new(MARGIN, base), Point::new(MARGIN + 12 * col, base + 2))];
        for (m, n) in n.iter().enumerate() {
            let x = MARGIN + m as isize * col;
            // Four side by side; more make taller candles.
            let (many, tall) = ((*n).min(4), 18 + 5 * (n - 4).clamp(0, 4));
            let from = x + (col - many * 6 + 3) / 2;
            for i in 0..many {
                let cx = from + i * 6;
                rects.push((Point::new(cx, base - tall), Point::new(cx + 2, base - 1)));
                rects.push((Point::new(cx + 1, base - tall - 3), Point::new(cx + 1, base - tall - 2)));
                rects.push((Point::new(cx, base - tall - 7), Point::new(cx + 2, base - tall - 4)));
                rects.push((Point::new(cx + 1, base - tall - 9), Point::new(cx + 1, base - tall - 8)));
            }
            self.canvas.text_centered(Point::new(x, base + 5), Point::new(x + col, base + 5 + small), GlyphStyle::Small, &"JFMAMJJASOND"[m..m + 1]);
            if this == Some(m) {
                self.canvas.frame(Point::new(x + 3, base + 4), Point::new(x + col - 4, base + 6 + small), 1);
            }
        }
        self.canvas.fill_rects(rects, PixelColor::Dark);
        base + small + 14
    }

    fn draw_search(&mut self) {
        let mut y = self.canvas.header("Search contacts");
        let bottom = self.footer_and_status("type · ↑↓ pick · Enter done · F4 cancel");
        y += self.canvas.text(y, GlyphStyle::Small, "Name, phone, email or notes:");
        let mut q = Zeroizing::new(self.ui.query.clone());
        q.push('_');
        let h = self.canvas.line_height(GlyphStyle::Regular);
        let w = self.canvas.size().x;
        self.canvas.frame(Point::new(MARGIN - 2, y - 2), Point::new(w - MARGIN + 1, y + h + 2), 1);
        y += self.canvas.text(y, GlyphStyle::Regular, &q) + 6;
        y += self.canvas.text(y, GlyphStyle::Small, &format!("Matches: {}", self.ui.filtered.len()));
        self.draw_contacts(y, bottom);
    }

    fn draw_view(&self) {
        let Some(e) = self.ui.target() else { return };
        let c = &e.contact;
        let top = self.canvas.header(&format!("{}{}", c.category.label(), if c.favorite { " · favorite" } else { "" }));
        let bottom = self.footer_and_status("T talked today · E edit · F favorite · D delete · F4 back");
        let w = self.canvas.size().x;
        // Laid out like a postcard: stamp and postmark, then the name, large.
        let (left, right) = (MARGIN + 12, w - MARGIN - 12);
        self.stamp(Point::new(right - STAMP, top + 14), &c.name);
        self.postmark(right - STAMP - 74, top + 14 + STAMP / 2, c.talked);
        let mut y = top + 14 + STAMP + 10;
        y += self.canvas.text_in(Point::new(left, y), Point::new(right, y + 3 * self.canvas.line_height(GlyphStyle::Large)), GlyphStyle::Large, &c.name) + 8;
        self.canvas.line(Point::new(left, y), Point::new(right, y));
        y += 10;
        let small = self.canvas.line_height(GlyphStyle::Small);
        let reg = self.canvas.line_height(GlyphStyle::Regular);
        let birthday = Zeroizing::new(match (birthday::parse(&c.birthday), self.ui.now) {
            (Some(b), Some(now)) => format!("{}, {}", birthday::format(b), when(birthday::days_until(b, now))),
            _ => c.birthday.clone(),
        });
        for (label, value) in [("Phone", &c.phone), ("Email", &c.email), ("Birthday", &*birthday), ("Notes", &c.notes)] {
            if value.is_empty() || y + small + reg > bottom {
                continue;
            }
            self.canvas.text_in(Point::new(left, y), Point::new(right, y + small), GlyphStyle::Small, label);
            y += small + 2;
            let most = if label == "Notes" { 5 } else { 2 };
            y += self.canvas.text_in(Point::new(left, y), Point::new(right, (y + most * reg).min(bottom)), GlyphStyle::Regular, value) + 10;
        }
        if c.phone.is_empty() && c.email.is_empty() && c.notes.is_empty() {
            self.canvas.text_in(Point::new(left, y), Point::new(right, y + reg), GlyphStyle::Regular, "Only a name so far. E adds more.");
            y += reg + 10;
        }
        self.canvas.frame(Point::new(MARGIN, top + 6), Point::new(w - MARGIN, y), 2);
        let basis = e.basis.as_deref().unwrap_or("?");
        if y + small + 8 < bottom {
            self.canvas.text(y + 8, GlyphStyle::Small, &format!("Kept in basis {basis}"));
        }
    }

    /// A stamp with a perforated edge.
    fn stamp(&self, at: Point, name: &str) {
        let cell = (STAMP - 12) / stamp::SIZE as isize;
        let edge = (STAMP - cell * stamp::SIZE as isize) / 2;
        let mut rects = Vec::new();
        // Teeth: three pixels on, three off, all round.
        for i in (0..STAMP).step_by(6) {
            for (x, y, dx, dy) in [(i, 0, 2, 1), (i, STAMP - 2, 2, 1), (0, i, 1, 2), (STAMP - 2, i, 1, 2)] {
                rects.push((Point::new(at.x + x, at.y + y), Point::new(at.x + x + dx, at.y + y + dy)));
            }
        }
        for (r, row) in stamp::picture(name).iter().enumerate() {
            let mut x = 0;
            while x < row.len() {
                let run = row[x..].iter().take_while(|c| **c).count();
                if run > 0 {
                    let tl = Point::new(at.x + edge + x as isize * cell, at.y + edge + r as isize * cell);
                    rects.push((tl, Point::new(tl.x + run as isize * cell - 1, tl.y + cell - 1)));
                }
                x += run + 1;
            }
        }
        self.canvas.fill_rects(rects, PixelColor::Dark);
    }

    /// The day you last talked, struck beside the stamp.
    fn postmark(&self, x: isize, y: isize, talked: u32) {
        let small = self.canvas.line_height(GlyphStyle::Small);
        if talked == 0 {
            return;
        }
        let (cx, cy) = (x as i32, y as i32);
        // Waves from the ring to the stamp.
        let waves = (-2..=2).flat_map(|k| {
            (0..11).map(move |i| {
                let at = |i: i32| (cx + 32 + i * 4, cy + k * 9 + [0, 2, 0, -2][(i % 4) as usize]);
                (at(i), at(i + 1))
            })
        });
        self.canvas.lines(waves, self.canvas.content_area(), 1);
        self.canvas.circles([((cx, cy), 30), ((cx, cy), 27)], 1, false);
        self.canvas.text_centered(Point::new(x - 24, y - small / 2), Point::new(x + 24, y + small / 2), GlyphStyle::Small, &stamp::date(talked));
        if let Some(today) = self.ui.today() {
            let text = format!("You talked {}", stamp::ago(talked, today));
            self.canvas.text_in(Point::new(MARGIN + 12, y - small / 2), Point::new(x - 34, y + 2 * small), GlyphStyle::Small, &text);
        }
    }

    fn draw_edit(&self) {
        let title = if self.ui.is_new() { "New contact" } else { "Edit contact" };
        let mut y = self.canvas.header(title);
        let bottom = self.footer_and_status("↑↓ field · Enter next · F2 save · F4 cancel");
        let w = self.canvas.size().x;
        let row_h = self.canvas.line_height(GlyphStyle::Regular) + 6;
        let f = &self.ui.form;
        for (i, field) in Field::ALL.iter().enumerate() {
            let selected = i == self.ui.field;
            let mut line = Zeroizing::new(String::new());
            line.push_str(if selected { "▸ " } else { "  " });
            match field {
                Field::Save => line.push_str("[ Save ]"),
                Field::Category => line.push_str(&format!("Category: ◂ {} ▸", f.category.label())),
                _ => {
                    let v = match field {
                        Field::Name => &f.name,
                        Field::Phone => &f.phone,
                        Field::Email => &f.email,
                        Field::Birthday => &f.birthday,
                        _ => &f.notes,
                    };
                    line.push_str(field.label());
                    line.push_str(": ");
                    // Show the end of a long line being typed, not its start.
                    let most = if selected && *field != Field::Notes { 30 } else { usize::MAX };
                    let n = v.chars().count();
                    if n > most {
                        line.push('…');
                    }
                    line.extend(v.chars().skip(n.saturating_sub(most)));
                    if selected {
                        line.push('_');
                    }
                }
            }
            // Notes may wrap; give it extra room.
            let h = if *field == Field::Notes { row_h * 3 } else { row_h };
            if y + h > bottom {
                break;
            }
            self.canvas.text_in(Point::new(MARGIN + 2, y + 3), Point::new(w - MARGIN - 2, y + h - 3), GlyphStyle::Regular, &line);
            if selected {
                self.canvas.frame(Point::new(MARGIN - 2, y), Point::new(w - MARGIN + 1, y + h - 1), 1);
            }
            y += h + 2;
        }
        if self.ui.current_field() == Field::Birthday {
            y += self.canvas.text(y, GlyphStyle::Small, "A day and a month, like 16 Jan") + 2;
        }
        if y < bottom && self.ui.is_new() {
            let target = self.store.target_basis().unwrap_or_else(|| "?".into());
            self.canvas.text(y, GlyphStyle::Small, &format!("New contacts go to basis: {target}"));
        }
    }

    fn draw_confirm_delete(&self) {
        let Some(e) = self.ui.target() else { return };
        let mut y = self.canvas.header("Delete contact?");
        let bottom = self.footer_and_status("Y delete · any other key cancels");
        y += self.canvas.text(y, GlyphStyle::Bold, &e.contact.name);
        y += 6;
        self.para(y, bottom, GlyphStyle::Small, "This can't be undone. Old flash pages are not overwritten immediately.");
    }

    fn draw_confirm_discard(&self) {
        let mut y = self.canvas.header("Discard changes?");
        self.footer_and_status("Y discard · any other key keeps editing");
        y += 6;
        self.canvas.text(y, GlyphStyle::Regular, "Unsaved changes will be lost.");
    }
}
