//! Interactive state machine of the tracker.
//!
//! [`Session`] owns the loaded [`TrackerData`], the Day currently shown, the
//! open inline editor and the open date picker. The UI layer is a thin mirror:
//! it forwards user actions to these methods and re-reads the view data.
//!
//! ## Rules implemented here
//!
//! * Tapping an Empty Slot opens the editor as a new Done Slot. Tapping a
//!   colored (Done or Missed) Slot opens the editor for its current state.
//!   Tapping never cycles the state on its own.
//! * Inside the editor, Done / Missed switch the Slot's state explicitly, and
//!   Clear removes the Slot's state and both remembered notes.
//! * Every Done/Missed Slot needs a non-blank note. While the editor is open
//!   the note is live (may be blank); saving (`close_editor`), dismissing,
//!   switching state/slot, changing the Day, or exporting commits with the
//!   **blank rule**: a blank note reverts *that* Slot to Empty and clears
//!   *that* state's note, leaving the other state's note untouched.
//! * Done and Missed have separate, remembered notes. A state change hides the
//!   other note but never discards it.
//! * Future Days are locked; past Days (including earlier Slots on today) are
//!   editable.

use crate::date::{month_grid, parse_now_info, Date, MAX_DATE, MIN_DATE};
use crate::model::{
    editor_hint, editor_label, slot_col, slot_range_label, slot_row, Editor, Slot, State, Theme,
    TrackerData, FIRST_HOUR, MAX_NOTE_CHARS, SLOT_COUNT,
};
use crate::storage::{self, Backup, BackupSummary};

/// Longest preview text handed to the UI; the UI elides it to one line.
const PREVIEW_CHARS: usize = 180;

/// Read-only description of one Slot for the UI's 54-entry model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotViewData {
    /// Visual state: while the editor is open on this Slot, its pending state.
    pub state: State,
    /// One-line preview of the current state's note; empty = no chip to show.
    pub preview: String,
    /// True when the inline editor belongs to this Slot.
    pub editing: bool,
    /// True for the Slot containing the current time (today only).
    pub is_now: bool,
}

/// One cell of the date picker grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerCell {
    pub label: String,
    pub iso: String,
    pub disabled: bool,
    pub selected: bool,
    pub is_today: bool,
    /// True when this Day has at least one Slot with a state or a remembered note.
    pub has_data: bool,
}

/// Everything the date picker overlay needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerState {
    pub year: i32,
    pub month: u32,
    /// "December 2026"
    pub title: String,
    pub can_prev: bool,
    pub can_next: bool,
    pub cells: Vec<PickerCell>,
}

/// Interactive tracker session.
pub struct Session {
    data: TrackerData,
    today: Date,
    now_minutes: u32,
    view_date: Date,
    editor: Option<Editor>,
    /// Month shown by the date picker while it is open, as `(year, month)`.
    picker: Option<(i32, u32)>,
    dirty: bool,
}

fn clamp_supported(date: Date) -> Date {
    if date < MIN_DATE {
        MIN_DATE
    } else if date > MAX_DATE {
        MAX_DATE
    } else {
        date
    }
}

/// Applies the blank-note rule to persisted/in-memory data: a colored Slot with
/// a blank note for its own state becomes Empty and that note is cleared.
fn normalize_tracker(data: &mut TrackerData) {
    for day in data.days.values_mut() {
        for slot in day.slots.values_mut() {
            match slot.state {
                State::Done if slot.done_note.trim().is_empty() => {
                    slot.state = State::Empty;
                    slot.done_note.clear();
                }
                State::Missed if slot.missed_note.trim().is_empty() => {
                    slot.state = State::Empty;
                    slot.missed_note.clear();
                }
                _ => {}
            }
        }
        day.slots.retain(|_, slot| !slot.is_prunable());
    }
    data.days.retain(|_, day| !day.slots.is_empty());
}

/// Collapses whitespace to single spaces, trims, and caps the length.
fn preview_of(note: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    let mut count = 0usize;
    for ch in note.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if count >= PREVIEW_CHARS {
                out.push('…');
                return out;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= PREVIEW_CHARS {
            out.push('…');
            return out;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Index of the Slot that contains `minute` (minutes since midnight), if the
/// schedule (6 AM to midnight) covers it.
pub fn slot_for_minute(minute: u32) -> Option<usize> {
    let start = FIRST_HOUR * 60;
    let end = 24 * 60;
    if !(start..end).contains(&minute) {
        return None;
    }
    let idx = ((minute - start) / 20) as usize;
    (idx < SLOT_COUNT).then_some(idx)
}

impl Session {
    /// Creates a session showing `today`. `now_minutes` is minutes since local
    /// midnight. Blank-note inconsistencies in `data` are normalized away.
    pub fn new(mut data: TrackerData, today: Date, now_minutes: u32) -> Session {
        normalize_tracker(&mut data);
        let today = clamp_supported(today);
        Session {
            data,
            today,
            now_minutes: now_minutes.min(24 * 60 - 1),
            view_date: today,
            editor: None,
            picker: None,
            dirty: false,
        }
    }

    // ----- read-only access -------------------------------------------------

    pub fn data(&self) -> &TrackerData {
        &self.data
    }

    pub fn today(&self) -> Date {
        self.today
    }

    pub fn view_date(&self) -> Date {
        self.view_date
    }

    pub fn now_minutes(&self) -> u32 {
        self.now_minutes
    }

    pub fn theme(&self) -> Theme {
        self.data.theme
    }

    pub fn editor(&self) -> Option<Editor> {
        self.editor
    }

    pub fn is_editing(&self) -> bool {
        self.editor.is_some()
    }

    /// True when something changed since the last [`Session::mark_saved`].
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    pub fn is_picker_open(&self) -> bool {
        self.picker.is_some()
    }

    pub fn can_go_prev(&self) -> bool {
        self.view_date > MIN_DATE
    }

    pub fn can_go_next(&self) -> bool {
        self.view_date < self.today
    }

    pub fn can_go_today(&self) -> bool {
        self.view_date != self.today
    }

    /// "Today", "Yesterday" or "Past day".
    pub fn relative_day_label(&self) -> &'static str {
        if self.view_date == self.today {
            "Today"
        } else if self.view_date == self.today.prev_day() {
            "Yesterday"
        } else {
            "Past day"
        }
    }

    /// Visual state of a Slot (includes a pending editor state).
    pub fn slot_state(&self, slot: u8) -> State {
        if slot as usize >= SLOT_COUNT {
            return State::Empty;
        }
        if let Some(ed) = self.editor {
            if ed.slot == slot {
                return ed.kind;
            }
        }
        self.slot_entry(slot).map_or(State::Empty, |s| s.state)
    }

    /// Current editor title, e.g. "Done · 6:00–6:20 AM".
    pub fn editor_title(&self) -> String {
        match self.editor {
            Some(ed) => editor_label(ed.kind, ed.slot as usize),
            None => String::new(),
        }
    }

    /// Placeholder for the open editor's text field.
    pub fn editor_hint(&self) -> &'static str {
        match self.editor {
            Some(ed) => editor_hint(ed.kind),
            None => "",
        }
    }

    /// Live text of the open editor (the pending note of the edited Slot).
    pub fn editor_text(&self) -> String {
        let Some(ed) = self.editor else {
            return String::new();
        };
        let note = self
            .slot_entry(ed.slot)
            .map_or("", |s| s.note(ed.kind));
        if note.chars().count() > MAX_NOTE_CHARS {
            note.chars().take(MAX_NOTE_CHARS).collect()
        } else {
            note.to_string()
        }
    }

    /// The 54-entry model shown by the UI.
    pub fn slot_views(&self) -> Vec<SlotViewData> {
        let key = self.view_date.to_iso();
        let day = self.data.days.get(&key);
        let now_slot = if self.view_date == self.today {
            slot_for_minute(self.now_minutes)
        } else {
            None
        };
        (0..SLOT_COUNT)
            .map(|i| {
                let idx = i as u8;
                let editing = self.editor.map_or(false, |e| e.slot == idx);
                let state = if editing {
                    self.editor.map_or(State::Empty, |e| e.kind)
                } else {
                    day.and_then(|d| d.slots.get(&idx))
                        .map_or(State::Empty, |s| s.state)
                };
                let preview = match (editing, state) {
                    (true, _) | (false, State::Empty) => String::new(),
                    (false, kind) => {
                        let note = day.and_then(|d| d.slots.get(&idx)).map_or("", |s| s.note(kind));
                        if note.trim().is_empty() {
                            String::new()
                        } else {
                            preview_of(note)
                        }
                    }
                };
                SlotViewData {
                    state,
                    preview,
                    editing,
                    is_now: now_slot == Some(i),
                }
            })
            .collect()
    }

    // ----- internals --------------------------------------------------------

    fn slot_entry(&self, slot: u8) -> Option<&Slot> {
        if slot as usize >= SLOT_COUNT {
            return None;
        }
        self.data
            .days
            .get(&self.view_date.to_iso())
            .and_then(|d| d.slots.get(&slot))
    }

    fn slot_entry_mut(&mut self, slot: u8) -> &mut Slot {
        let key = self.view_date.to_iso();
        self.data
            .days
            .entry(key)
            .or_default()
            .slots
            .entry(slot)
            .or_default()
    }

    fn prune_date(&mut self, key: &str) {
        let mut remove_day = false;
        if let Some(day) = self.data.days.get_mut(key) {
            day.slots.retain(|_, slot| !slot.is_prunable());
            remove_day = day.slots.is_empty();
        }
        if remove_day {
            self.data.days.remove(key);
        }
    }

    fn prune_current_day(&mut self) {
        let key = self.view_date.to_iso();
        self.prune_date(&key);
    }

    fn set_state_raw(&mut self, slot: u8, state: State) {
        if state == State::Empty {
            if let Some(s) = self
                .data
                .days
                .get_mut(&self.view_date.to_iso())
                .and_then(|d| d.slots.get_mut(&slot))
            {
                s.state = State::Empty;
            }
            self.prune_current_day();
        } else {
            self.slot_entry_mut(slot).state = state;
        }
        self.dirty = true;
    }

    /// Closes the editor and applies the blank rule to its note:
    /// blank → Slot becomes Empty and that state's note is cleared; otherwise
    /// the note is trimmed and the Slot keeps the editor's state.
    fn finish_editor(&mut self) {
        let Some(ed) = self.editor.take() else {
            return;
        };
        let key = self.view_date.to_iso();
        if let Some(day) = self.data.days.get_mut(&key) {
            if let Some(slot) = day.slots.get_mut(&ed.slot) {
                if let Some(note) = slot.note_mut(ed.kind) {
                    let trimmed = note.trim();
                    if trimmed.is_empty() {
                        note.clear();
                        slot.state = State::Empty;
                    } else if trimmed.len() != note.len() {
                        *note = trimmed.to_string();
                    }
                }
            }
        }
        self.prune_date(&key);
        self.dirty = true;
    }

    // ----- user actions -----------------------------------------------------

    /// Tap on a Slot box: an Empty Slot opens the editor as a new Done Slot; a
    /// Done/Missed Slot opens the editor for its current state and note. Taps
    /// never cycle the state; state changes are explicit inside the editor.
    pub fn tap_slot(&mut self, slot: u8) {
        if slot as usize >= SLOT_COUNT {
            return;
        }
        if self.editor.map_or(false, |e| e.slot == slot) {
            return; // already editing this Slot
        }
        if self.editor.is_some() {
            // Switching boxes commits the previous editor first (blank rule).
            self.finish_editor();
        }
        let state = self.slot_state(slot);
        match state {
            State::Empty => {
                self.set_state_raw(slot, State::Done);
                self.editor = Some(Editor {
                    slot,
                    kind: State::Done,
                });
            }
            State::Done | State::Missed => {
                self.editor = Some(Editor { slot, kind: state });
            }
        }
    }

    /// Explicit Done / Missed switch inside the open editor. Switching commits
    /// the previous state's draft with the blank rule, then edits the chosen
    /// state (restoring its remembered note, if any).
    pub fn set_editor_kind(&mut self, kind: State) {
        let Some(ed) = self.editor else {
            return;
        };
        if kind == State::Empty || kind == ed.kind {
            return;
        }
        self.finish_editor();
        self.set_state_raw(ed.slot, kind);
        self.editor = Some(Editor { slot: ed.slot, kind });
    }

    /// Explicit Clear button in the open editor: removes the Slot's state and
    /// clears both of its remembered notes.
    pub fn clear_editor(&mut self) {
        let Some(ed) = self.editor.take() else {
            return;
        };
        let key = self.view_date.to_iso();
        if let Some(day) = self.data.days.get_mut(&key) {
            if let Some(slot) = day.slots.get_mut(&ed.slot) {
                slot.state = State::Empty;
                slot.done_note.clear();
                slot.missed_note.clear();
            }
        }
        self.prune_date(&key);
        self.dirty = true;
    }

    /// Reopens the editor for a non-Empty Slot's current state (used by tests
    /// and any non-grid entry point).
    pub fn tap_preview(&mut self, slot: u8) {
        if slot as usize >= SLOT_COUNT {
            return;
        }
        if self.editor.map_or(false, |e| e.slot == slot) {
            return;
        }
        if self.editor.is_some() {
            self.finish_editor();
        }
        let state = self.slot_state(slot);
        if state != State::Empty {
            self.editor = Some(Editor { slot, kind: state });
        }
    }

    /// Live update while typing. The text is capped at [`MAX_NOTE_CHARS`].
    pub fn note_edited(&mut self, text: &str) {
        let Some(ed) = self.editor else {
            return;
        };
        let capped: String = if text.chars().count() > MAX_NOTE_CHARS {
            text.chars().take(MAX_NOTE_CHARS).collect()
        } else {
            text.to_string()
        };
        let slot = self.slot_entry_mut(ed.slot);
        if let Some(note) = slot.note_mut(ed.kind) {
            if *note != capped {
                *note = capped;
                self.dirty = true;
            }
        }
    }

    /// Done button / tap outside / anything that dismisses the editor.
    pub fn close_editor(&mut self) {
        if self.editor.is_some() {
            self.finish_editor();
        }
    }

    /// Switches the visible Day. Commits any open editor first. Future and
    /// unsupported dates are ignored.
    pub fn set_view_date(&mut self, date: Date) {
        if date < MIN_DATE || date > self.today || date == self.view_date {
            return;
        }
        if self.editor.is_some() {
            self.finish_editor();
        }
        self.view_date = date;
        self.picker = None;
    }

    pub fn prev_day(&mut self) {
        if self.can_go_prev() {
            self.set_view_date(self.view_date.prev_day());
        }
    }

    pub fn next_day(&mut self) {
        if self.can_go_next() {
            self.set_view_date(self.view_date.next_day());
        }
    }

    pub fn go_today(&mut self) {
        self.set_view_date(self.today);
        // Even when already on today, the shortcut dismisses the picker.
        self.picker = None;
    }

    // ----- date picker ------------------------------------------------------

    /// Opens the calendar on the month of the Day being viewed.
    pub fn open_picker(&mut self) {
        if self.editor.is_some() {
            self.finish_editor();
        }
        self.picker = Some((self.view_date.year, self.view_date.month));
    }

    pub fn close_picker(&mut self) {
        self.picker = None;
    }

    pub fn picker_prev_month(&mut self) {
        if let Some((y, m)) = self.picker {
            if (y, m) > (MIN_DATE.year, MIN_DATE.month) {
                self.picker = Some(Date::add_months(y, m, -1));
            }
        }
    }

    pub fn picker_next_month(&mut self) {
        if let Some((y, m)) = self.picker {
            if (y, m) < (self.today.year, self.today.month) {
                self.picker = Some(Date::add_months(y, m, 1));
            }
        }
    }

    /// Snapshot of the open picker, or `None` when it is closed.
    pub fn picker_state(&self) -> Option<PickerState> {
        let (y, m) = self.picker?;
        let raw = month_grid(y, m, self.today, self.view_date);
        let cells = raw
            .into_iter()
            .map(|c| {
                let has_data = Date::parse_iso(&c.iso).map_or(false, |d| self.day_has_data(d));
                PickerCell {
                    label: c.label,
                    iso: c.iso,
                    disabled: c.disabled,
                    selected: c.selected,
                    is_today: c.is_today,
                    has_data,
                }
            })
            .collect();
        Some(PickerState {
            year: y,
            month: m,
            title: Date::month_label(y, m),
            can_prev: (y, m) > (MIN_DATE.year, MIN_DATE.month),
            can_next: (y, m) < (self.today.year, self.today.month),
            cells,
        })
    }

    /// Picks a Day from the calendar. Returns false (and keeps the picker open)
    /// for padding cells, future Days and malformed dates.
    pub fn picker_pick(&mut self, iso: &str) -> bool {
        if self.picker.is_none() {
            return false;
        }
        let Some(date) = Date::parse_iso(iso) else {
            return false;
        };
        if date < MIN_DATE || date > self.today {
            return false;
        }
        self.picker = None;
        // picker state must not linger while set_view_date runs (it clears it too)
        self.set_view_date(date);
        true
    }

    fn day_has_data(&self, date: Date) -> bool {
        self.data
            .days
            .get(&date.to_iso())
            .map_or(false, |d| d.slots.values().any(|s| !s.is_prunable()))
    }

    // ----- theme, backup, restore -------------------------------------------

    /// Moves to the next theme, committing any open editor first.
    pub fn cycle_theme(&mut self) -> Theme {
        if self.editor.is_some() {
            self.finish_editor();
        }
        let next = self.data.theme.next();
        if next != self.data.theme {
            self.data.theme = next;
            self.dirty = true;
        }
        next
    }

    /// Selects a specific theme (commits any open editor first).
    pub fn set_theme(&mut self, theme: Theme) {
        if self.editor.is_some() {
            self.finish_editor();
        }
        if self.data.theme != theme {
            self.data.theme = theme;
            self.dirty = true;
        }
    }

    /// Commits the editor and produces the backup JSON.
    pub fn export_backup(&mut self, exported_at: &str) -> Result<String, String> {
        if self.editor.is_some() {
            self.finish_editor();
        }
        storage::encode_backup(&self.data, exported_at)
    }

    /// Replaces **all** current data with a previously validated backup.
    pub fn apply_restore(&mut self, backup: Backup) {
        self.data = TrackerData {
            theme: backup.theme,
            days: backup.days,
        };
        self.editor = None;
        self.picker = None;
        self.view_date = self.today;
        self.dirty = true;
    }

    /// Validates backup JSON and, only if it is valid, replaces all data.
    /// On error nothing changes.
    pub fn restore_from_json(&mut self, json: &str) -> Result<BackupSummary, String> {
        let backup = storage::decode_backup(json)?;
        let summary = backup.summary();
        self.apply_restore(backup);
        Ok(summary)
    }

    // ----- clock ------------------------------------------------------------

    /// Updates "today" and the current time from a `YYYY-MM-DDTHH:MM` snapshot.
    /// Returns true when something visible changed (current Slot, today,
    /// rollover of the viewed Day, or picker limits).
    ///
    /// Rollover rule: if the user was looking at the old Today, the view follows
    /// into the new Today (committing any open editor first). A user looking at
    /// an older past Day stays there.
    pub fn clock_tick(&mut self, now_info: &str) -> bool {
        let Some((date, minutes)) = parse_now_info(now_info) else {
            return false;
        };
        let date = clamp_supported(date);
        let old_now_slot = self.current_slot();
        let old_today = self.today;
        let old_view = self.view_date;
        let old_picker = self.picker;
        self.now_minutes = minutes;

        if date != old_today {
            self.today = date;
            if old_view == old_today {
                // The view was following Today: it follows into the new Today.
                if self.editor.is_some() {
                    self.finish_editor();
                }
                self.view_date = date;
            } else if self.view_date > date {
                // The device clock moved backwards past the Day on screen.
                if self.editor.is_some() {
                    self.finish_editor();
                }
                self.view_date = date;
            }
            if let Some((py, pm)) = self.picker {
                // An open calendar must never point past the new Today.
                if (py, pm) > (date.year, date.month) {
                    self.picker = Some((date.year, date.month));
                }
            }
        }
        let new_now_slot = self.current_slot();
        old_now_slot != new_now_slot
            || old_today != self.today
            || old_view != self.view_date
            || old_picker != self.picker
    }

    fn current_slot(&self) -> Option<usize> {
        if self.view_date == self.today {
            slot_for_minute(self.now_minutes)
        } else {
            None
        }
    }
}

/// Helpers used by the app crate for row/column geometry of the 54-entry model.
pub fn row_of(slot: usize) -> usize {
    slot_row(slot)
}

pub fn col_of(slot: usize) -> usize {
    slot_col(slot)
}

/// "Done · 6:00–6:20 AM" for an explicit slot (used by tests and tooltips).
pub fn editor_label_for(kind: State, slot: usize) -> String {
    editor_label(kind, slot)
}

/// Range label of a slot, re-exported for the app crate.
pub fn range_label(slot: usize) -> String {
    slot_range_label(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HOUR_COUNT, SLOTS_PER_HOUR};
    use crate::storage::decode_backup;

    const TODAY: &str = "2026-12-28";
    const NOW: &str = "2026-12-28T10:05";

    fn date(s: &str) -> Date {
        Date::parse_iso(s).unwrap()
    }

    fn new_session() -> Session {
        let (today, minutes) = parse_now_info(NOW).unwrap();
        Session::new(TrackerData::default(), today, minutes)
    }

    fn slot_of(session: &Session, slot: u8) -> Option<Slot> {
        session
            .data
            .days
            .get(&session.view_date.to_iso())
            .and_then(|d| d.slots.get(&slot))
            .cloned()
    }

    fn state_of(session: &Session, slot: u8) -> State {
        slot_of(session, slot).map_or(State::Empty, |s| s.state)
    }

    fn notes_of(session: &Session, slot: u8) -> (String, String) {
        slot_of(session, slot).map_or((String::new(), String::new()), |s| {
            (s.done_note, s.missed_note)
        })
    }

    fn view_of(session: &Session, slot: usize) -> SlotViewData {
        session.slot_views()[slot].clone()
    }

    fn state_on(session: &Session, iso: &str, slot: u8) -> State {
        session
            .data
            .days
            .get(iso)
            .and_then(|d| d.slots.get(&slot))
            .map_or(State::Empty, |s| s.state)
    }

    fn notes_on(session: &Session, iso: &str, slot: u8) -> (String, String) {
        session
            .data
            .days
            .get(iso)
            .and_then(|d| d.slots.get(&slot))
            .map_or((String::new(), String::new()), |s| {
                (s.done_note.clone(), s.missed_note.clone())
            })
    }

    fn backup_json(session: &Session) -> String {
        let mut s = Session::new(session.data.clone(), session.today, session.now_minutes);
        s.export_backup("2026-12-28T12:00:00Z").unwrap()
    }

    // ----- geometry ---------------------------------------------------------

    #[test]
    fn geometry_matches_schedule() {
        assert_eq!(HOUR_COUNT * SLOTS_PER_HOUR, SLOT_COUNT);
        assert_eq!(SLOT_COUNT, 54);
        assert_eq!(row_of(0), 0);
        assert_eq!(col_of(0), 0);
        assert_eq!(row_of(53), 17);
        assert_eq!(col_of(53), 2);
        assert_eq!(range_label(0), "6:00–6:20 AM");
        assert_eq!(range_label(53), "11:40 PM–12:00 AM");
        assert_eq!(editor_label_for(State::Done, 9), "Done · 9:00–9:20 AM");
    }

    #[test]
    fn slot_for_minute_covers_six_am_to_midnight() {
        assert_eq!(slot_for_minute(0), None);
        assert_eq!(slot_for_minute(359), None);
        assert_eq!(slot_for_minute(360), Some(0));
        assert_eq!(slot_for_minute(379), Some(0));
        assert_eq!(slot_for_minute(380), Some(1));
        assert_eq!(slot_for_minute(12 * 60), Some(18)); // 12:00 PM
        assert_eq!(slot_for_minute(23 * 60 + 59), Some(53));
        assert_eq!(slot_for_minute(24 * 60), None);
    }

    // ----- startup ----------------------------------------------------------

    #[test]
    fn opens_on_today_and_empty_future_is_locked() {
        let mut s = new_session();
        assert_eq!(s.view_date(), date(TODAY));
        assert_eq!(s.today(), date(TODAY));
        assert!(!s.can_go_next());
        assert!(!s.can_go_today());
        assert!(s.can_go_prev());
        assert_eq!(s.relative_day_label(), "Today");
        assert!(!s.is_dirty());
        assert!(s.slot_views().iter().all(|v| v.state == State::Empty));
        assert!(!s.slot_views()[0].editing);

        // Next-day is locked on today.
        s.next_day();
        assert_eq!(s.view_date(), date(TODAY));
        // Setting a future date directly is ignored too.
        s.set_view_date(date("2026-12-29"));
        assert_eq!(s.view_date(), date(TODAY));

        // Past days are reachable and labelled.
        s.prev_day();
        assert_eq!(s.view_date(), date("2026-12-27"));
        assert_eq!(s.relative_day_label(), "Yesterday");
        assert!(s.can_go_next());
        s.prev_day();
        assert_eq!(s.relative_day_label(), "Past day");
        s.next_day();
        s.next_day();
        assert_eq!(s.view_date(), date(TODAY));
        assert!(!s.can_go_next());
        // Cannot step before 1970-01-01.
        s.set_view_date(date("1970-01-01"));
        assert!(!s.can_go_prev());
        s.prev_day();
        assert_eq!(s.view_date(), date("1970-01-01"));
    }

    #[test]
    fn new_normalizes_blank_colored_slots() {
        let mut data = TrackerData::default();
        let mut day = crate::model::DayData::default();
        day.slots.insert(
            0,
            Slot {
                state: State::Done,
                done_note: "   ".into(),
                missed_note: "phone".into(),
            },
        );
        data.days.insert(TODAY.into(), day);
        let (today, minutes) = parse_now_info(NOW).unwrap();
        let s = Session::new(data, today, minutes);
        assert_eq!(state_of(&s, 0), State::Empty);
        assert_eq!(notes_of(&s, 0), (String::new(), "phone".to_string()));
        assert!(!s.is_dirty());
    }

    // ----- state cycle & editors --------------------------------------------

    #[test]
    fn empty_to_done_opens_editor_and_requires_note() {
        let mut s = new_session();
        s.tap_slot(5);
        assert_eq!(s.slot_state(5), State::Done);
        assert_eq!(s.editor(), Some(Editor { slot: 5, kind: State::Done }));
        assert_eq!(s.editor_title(), "Done · 7:40–8:00 AM");
        assert_eq!(s.editor_text(), "");
        assert!(s.editor_hint().contains("did you do"));
        // The preview chip is hidden while editing, the box shows editing.
        let v = view_of(&s, 5);
        assert_eq!(v.state, State::Done);
        assert!(v.editing);
        assert_eq!(v.preview, "");

        // Untouched + closed => blank rule => Empty, no notes.
        s.close_editor();
        assert_eq!(s.slot_state(5), State::Empty);
        assert_eq!(notes_of(&s, 5), (String::new(), String::new()));
        assert_eq!(s.editor(), None);
        assert!(!s.data.days.contains_key(TODAY), "empty days are pruned");

        // With a note it stays Done and shows a preview.
        s.tap_slot(5);
        s.note_edited("  Read a chapter\nof Rust  ");
        assert_eq!(s.editor_text(), "  Read a chapter\nof Rust  ");
        s.close_editor();
        assert_eq!(state_of(&s, 5), State::Done);
        assert_eq!(notes_of(&s, 5), ("Read a chapter\nof Rust".to_string(), String::new()));
        let v = view_of(&s, 5);
        assert_eq!(v.state, State::Done);
        assert!(!v.editing);
        assert_eq!(v.preview, "Read a chapter of Rust");
    }

    #[test]
    fn earlier_slot_on_today_can_be_backfilled_later_the_same_day() {
        // 9 PM (1260 minutes) is long after the 6:00–6:20 AM Slot (slot 0).
        let (today, minutes) = parse_now_info("2026-12-28T21:00").unwrap();
        let mut s = Session::new(TrackerData::default(), today, minutes);
        s.tap_slot(0);
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Done }));
        assert_eq!(s.editor_title(), "Done · 6:00–6:20 AM");
        s.note_edited("Backfilled early activity");
        s.close_editor();
        assert_eq!(state_of(&s, 0), State::Done);
        assert_eq!(notes_of(&s, 0).0, "Backfilled early activity");
        // No slot on today is blocked by the current time.
        for slot in 0..SLOT_COUNT as u8 {
            s.tap_slot(slot);
            assert!(s.editor().is_some(), "slot {slot} should be editable");
            s.close_editor();
        }
    }

    #[test]
    fn whitespace_only_note_reverts_to_empty_and_clears_only_that_note() {
        let mut s = new_session();
        // Done("studied") on slot 0.
        s.tap_slot(0);
        s.note_edited("studied");
        s.close_editor();
        assert_eq!(state_of(&s, 0), State::Done);

        // Green -> red: explicit Missed switch commits Done (preserved, hidden)
        // and opens a blank Missed editor.
        s.tap_slot(0);
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Done }));
        assert_eq!(s.editor_text(), "studied");
        s.set_editor_kind(State::Missed);
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Missed }));
        assert_eq!(s.editor_text(), "");
        s.note_edited("   \n\t ");
        s.close_editor();
        // Blank Missed -> Empty, Missed cleared, Done still remembered.
        assert_eq!(state_of(&s, 0), State::Empty);
        assert_eq!(notes_of(&s, 0), ("studied".to_string(), String::new()));
        // Empty slots never show a preview, even with a remembered note.
        assert_eq!(view_of(&s, 0).preview, "");

        // Empty -> Done reopens the remembered Done note; switching to Missed
        // gives it a real note.
        s.tap_slot(0);
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Done }));
        assert_eq!(s.editor_text(), "studied");
        s.set_editor_kind(State::Missed);
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Missed }));
        assert_eq!(s.editor_text(), "");
        s.note_edited("phone");
        s.close_editor();
        assert_eq!(state_of(&s, 0), State::Missed);
        assert_eq!(notes_of(&s, 0), ("studied".to_string(), "phone".to_string()));
        assert_eq!(view_of(&s, 0).preview, "phone");

        // Switching back to Done preserves the Missed note.
        s.tap_slot(0);
        s.set_editor_kind(State::Done);
        assert_eq!(s.editor_text(), "studied");
        s.close_editor();
        assert_eq!(state_of(&s, 0), State::Done);
        assert_eq!(notes_of(&s, 0), ("studied".to_string(), "phone".to_string()));

        // Wipe the Done note to spaces and save: only Done is cleared, the Slot
        // goes Empty, and the Missed note is untouched.
        s.tap_slot(0);
        s.note_edited("   ");
        s.close_editor();
        assert_eq!(state_of(&s, 0), State::Empty);
        assert_eq!(notes_of(&s, 0), (String::new(), "phone".to_string()));

        // The remembered Missed note comes back when switching to Missed.
        s.tap_slot(0); // Empty -> Done editor (Done was cleared, so blank)
        assert_eq!(s.editor_text(), "");
        s.set_editor_kind(State::Missed);
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Missed }));
        assert_eq!(s.editor_text(), "phone");
        s.close_editor();
        assert_eq!(state_of(&s, 0), State::Missed);
        assert_eq!(notes_of(&s, 0), (String::new(), "phone".to_string()));
    }

    #[test]
    fn blank_done_draft_then_switch_to_missed_does_not_keep_done() {
        let mut s = new_session();
        s.tap_slot(3);
        assert_eq!(s.editor(), Some(Editor { slot: 3, kind: State::Done }));
        // No typing. Explicitly switch to Missed: blank Done is discarded.
        s.set_editor_kind(State::Missed);
        assert_eq!(s.slot_state(3), State::Missed);
        assert_eq!(s.editor(), Some(Editor { slot: 3, kind: State::Missed }));
        // Close with a blank Missed editor: ends Empty, not Done.
        s.close_editor();
        assert_eq!(state_of(&s, 3), State::Empty);
        assert_eq!(notes_of(&s, 3), (String::new(), String::new()));
        assert!(!s.data.days.contains_key(TODAY));

        // Same flow but Missed gets a note while the (blank, invalid) Done draft is cleared.
        s.tap_slot(3); // Empty -> Done
        s.set_editor_kind(State::Missed); // blank Done cleared
        s.note_edited("scrolling");
        s.close_editor();
        assert_eq!(state_of(&s, 3), State::Missed);
        assert_eq!(notes_of(&s, 3), (String::new(), "scrolling".to_string()));
    }

    #[test]
    fn done_to_missed_preserves_done_note_and_remembers_both() {
        let mut s = new_session();
        s.tap_slot(10);
        s.note_edited("Wrote notes");
        // Switch to Missed: Done preserved (hidden), Missed editor starts blank.
        s.set_editor_kind(State::Missed);
        assert_eq!(s.slot_state(10), State::Missed);
        assert_eq!(s.editor(), Some(Editor { slot: 10, kind: State::Missed }));
        assert_eq!(s.editor_text(), "");
        assert!(s.editor_hint().contains("instead"));
        // Only the Missed note applies while editing is off; it is hidden now.
        assert_eq!(view_of(&s, 10).preview, "");
        s.note_edited("Phone call");
        s.close_editor();
        assert_eq!(state_of(&s, 10), State::Missed);
        assert_eq!(notes_of(&s, 10), ("Wrote notes".to_string(), "Phone call".to_string()));
        let v = view_of(&s, 10);
        assert_eq!(v.state, State::Missed);
        assert_eq!(v.preview, "Phone call");

        // Tapping the red box opens its current state and remembered note.
        s.tap_slot(10);
        assert_eq!(s.editor(), Some(Editor { slot: 10, kind: State::Missed }));
        assert_eq!(s.editor_text(), "Phone call");
        // Switching to Done shows the remembered Done note.
        s.set_editor_kind(State::Done);
        assert_eq!(s.editor(), Some(Editor { slot: 10, kind: State::Done }));
        assert_eq!(s.editor_text(), "Wrote notes");
        assert_eq!(s.editor_title(), "Done · 9:20–9:40 AM");
        s.close_editor();
        assert_eq!(state_of(&s, 10), State::Done);
        assert_eq!(notes_of(&s, 10), ("Wrote notes".to_string(), "Phone call".to_string()));
    }

    #[test]
    fn clear_editor_removes_state_and_both_notes() {
        let mut s = new_session();
        s.tap_slot(12);
        s.note_edited("done note");
        s.set_editor_kind(State::Missed);
        s.note_edited("missed note");
        s.close_editor();
        assert_eq!(state_of(&s, 12), State::Missed);

        s.tap_slot(12);
        s.clear_editor();
        assert_eq!(s.editor(), None);
        assert_eq!(state_of(&s, 12), State::Empty);
        assert_eq!(notes_of(&s, 12), (String::new(), String::new()));
        assert!(!s.data.days.contains_key(TODAY), "empty days are pruned");
        assert!(!view_of(&s, 12).editing);
    }

    #[test]
    fn tapping_another_box_commits_previous_editor_and_applies_blank_rule() {
        let mut s = new_session();
        // Editor A gets a real note; editor B is left blank and then abandoned.
        s.tap_slot(0);
        s.note_edited("Read");
        s.tap_slot(1); // commits slot 0 (Done stays), opens slot 1 Done
        assert_eq!(state_of(&s, 0), State::Done);
        assert_eq!(notes_of(&s, 0).0, "Read");
        assert_eq!(s.editor(), Some(Editor { slot: 1, kind: State::Done }));
        assert_eq!(s.editor_text(), "");
        // Abandon blank slot 1 by tapping slot 2.
        s.tap_slot(2);
        assert_eq!(state_of(&s, 1), State::Empty);
        assert_eq!(notes_of(&s, 1), (String::new(), String::new()));
        assert_eq!(s.editor(), Some(Editor { slot: 2, kind: State::Done }));
        // Switching to another slot that is Done opens its Done editor; state
        // changes are explicit.
        s.note_edited("Walk");
        s.close_editor();
        s.tap_slot(2); // Done -> opens Done editor with remembered note
        assert_eq!(s.editor(), Some(Editor { slot: 2, kind: State::Done }));
        assert_eq!(s.editor_text(), "Walk");
        s.set_editor_kind(State::Missed);
        s.note_edited("Nap");
        s.tap_slot(0); // commit slot 2 (Missed stays), then open slot 0 (Done)
        assert_eq!(state_of(&s, 2), State::Missed);
        assert_eq!(notes_of(&s, 2), ("Walk".to_string(), "Nap".to_string()));
        assert_eq!(s.slot_state(0), State::Done);
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Done }));
        assert_eq!(s.editor_text(), "Read");
    }

    #[test]
    fn tapping_preview_reopens_editor_for_its_state() {
        let mut s = new_session();
        s.tap_slot(7);
        s.note_edited("Gym");
        s.close_editor();
        // Preview tap reopens Done editor, text prefilled.
        s.tap_preview(7);
        assert_eq!(s.editor(), Some(Editor { slot: 7, kind: State::Done }));
        assert_eq!(s.editor_text(), "Gym");
        // Tapping the same preview again changes nothing.
        s.tap_preview(7);
        assert_eq!(s.editor(), Some(Editor { slot: 7, kind: State::Done }));
        // Tapping a preview on an Empty slot does nothing.
        s.close_editor();
        s.tap_preview(8);
        assert_eq!(s.editor(), None);
        // Switching preview while another editor is open commits the previous
        // editor (blank rule: a blank Missed slot 11 reverts to Empty).
        s.tap_slot(11);
        s.tap_preview(7);
        assert_eq!(state_of(&s, 11), State::Empty);
        assert_eq!(s.editor(), Some(Editor { slot: 7, kind: State::Done }));
        // Editing a blank Done note that was previously valid, then preview-tapping
        // the same slot keeps the editor; closing then reverts the slot.
        s.note_edited("   ");
        s.close_editor();
        assert_eq!(state_of(&s, 7), State::Empty);
        assert_eq!(notes_of(&s, 7), (String::new(), String::new()));
        assert_eq!(view_of(&s, 7).preview, "");
    }

    #[test]
    fn preview_tap_reopens_missed_and_other_state_note_is_remembered() {
        let mut s = new_session();
        // Create Done("work") -> Missed("slept").
        s.tap_slot(20);
        s.note_edited("work");
        s.set_editor_kind(State::Missed);
        s.note_edited("slept");
        s.close_editor();
        assert_eq!(state_of(&s, 20), State::Missed);
        s.tap_preview(20);
        assert_eq!(s.editor(), Some(Editor { slot: 20, kind: State::Missed }));
        assert_eq!(s.editor_text(), "slept");
        // Clear the note while editing and close: Missed cleared, Done "work" stays remembered.
        s.note_edited("");
        s.close_editor();
        assert_eq!(state_of(&s, 20), State::Empty);
        assert_eq!(notes_of(&s, 20), ("work".to_string(), String::new()));
    }

    #[test]
    fn note_editing_is_capped_and_only_affects_open_editor() {
        let mut s = new_session();
        // No editor: typing is ignored.
        s.note_edited("ignored");
        assert!(!s.is_dirty());
        assert!(s.data.days.is_empty());

        s.tap_slot(4);
        let long = "a".repeat(MAX_NOTE_CHARS + 50);
        s.note_edited(&long);
        let text = s.editor_text();
        assert_eq!(text.chars().count(), MAX_NOTE_CHARS);
        assert!(text.chars().all(|c| c == 'a'));
        s.close_editor();
        assert_eq!(notes_of(&s, 4).0.chars().count(), MAX_NOTE_CHARS);
    }

    #[test]
    fn changing_date_commits_editor_with_blank_rule() {
        let mut s = new_session();
        s.tap_slot(0);
        s.note_edited("kept");
        s.tap_slot(1); // blank Done editor on slot 1
        s.prev_day();
        assert_eq!(s.view_date(), date("2026-12-27"));
        assert_eq!(s.editor(), None);
        // Today kept slot 0, dropped blank slot 1 (checked on Today's record,
        // since the view now shows yesterday).
        assert_eq!(state_on(&s, TODAY, 0), State::Done);
        assert_eq!(state_on(&s, TODAY, 1), State::Empty);
        assert_eq!(notes_on(&s, TODAY, 0).0, "kept");
        assert!(!s.data().days[TODAY].slots.contains_key(&1));
        // Yesterday is independent and empty.
        assert!(s.slot_views().iter().all(|v| v.state == State::Empty));
        // Each date has its own record.
        s.tap_slot(0);
        s.note_edited("yesterday work");
        s.close_editor();
        assert_eq!(notes_on(&s, "2026-12-27", 0).0, "yesterday work");
        s.next_day();
        assert_eq!(state_of(&s, 0), State::Done);
        assert_eq!(notes_of(&s, 0).0, "kept");
        assert_eq!(s.data.days.len(), 2);

        // Blank-note draft when switching via arrow: the slot reverts to Empty.
        s.tap_slot(5);
        s.prev_day();
        assert_eq!(state_on(&s, TODAY, 5), State::Empty);
        assert!(!s.data.days[TODAY].slots.contains_key(&5));
    }

    #[test]
    fn go_today_returns_and_commits() {
        let mut s = new_session();
        s.prev_day();
        s.tap_slot(0);
        s.note_edited("draft");
        s.go_today();
        assert_eq!(s.view_date(), date(TODAY));
        assert_eq!(state_of(&s, 0), State::Empty);
        // In yesterday the draft was committed as Done.
        s.prev_day();
        assert_eq!(state_of(&s, 0), State::Done);
        assert_eq!(notes_of(&s, 0).0, "draft");
    }

    // ----- date picker ------------------------------------------------------

    #[test]
    fn picker_opens_on_viewed_month_and_picks_past_days() {
        let mut s = new_session();
        s.open_picker();
        assert!(s.is_picker_open());
        let p = s.picker_state().unwrap();
        assert_eq!(p.title, "December 2026");
        assert_eq!(p.cells.len(), 42);
        assert_eq!(p.can_prev, true);
        assert_eq!(p.can_next, false, "cannot browse months after today's month");
        // 28th is today, 29th+ disabled.
        let today_cell = p.cells.iter().find(|c| c.is_today).unwrap();
        assert_eq!(today_cell.iso, TODAY);
        assert!(today_cell.selected);
        assert!(p.cells.iter().filter(|c| !c.iso.is_empty() && c.iso.as_str() > TODAY).all(|c| c.disabled));

        // Future day is rejected and the picker stays open.
        assert!(!s.picker_pick("2026-12-29"));
        assert!(s.is_picker_open());
        // Padding cell is rejected.
        assert!(!s.picker_pick(""));
        assert!(!s.picker_pick("2026-13-01"));
        assert!(s.is_picker_open());

        // A past day is accepted, closes the picker and navigates.
        assert!(s.picker_pick("2026-12-10"));
        assert!(!s.is_picker_open());
        assert_eq!(s.view_date(), date("2026-12-10"));
        assert_eq!(s.picker_state(), None);
    }

    #[test]
    fn picker_month_navigation_is_clamped() {
        let mut s = new_session();
        s.prev_day(); // 2026-12-27
        s.open_picker();
        // Cannot go to a future month.
        s.picker_next_month();
        assert_eq!(s.picker_state().unwrap().title, "December 2026");
        s.picker_prev_month();
        let p = s.picker_state().unwrap();
        assert_eq!(p.title, "November 2026");
        assert!(p.can_next);
        // The view date doesn't change just by browsing.
        assert_eq!(s.view_date(), date("2026-12-27"));
        // Today cell still refers to the real today.
        assert!(p.cells.iter().all(|c| !c.is_today));

        // Jump to the minimum month: prev disabled.
        s.set_view_date(date("1970-01-01"));
        s.open_picker();
        assert!(!s.picker_state().unwrap().can_prev);
        s.picker_prev_month();
        assert_eq!(s.picker_state().unwrap().title, "January 1970");
        assert!(s.picker_pick("1970-01-01"));
        assert_eq!(s.view_date(), date("1970-01-01"));
    }

    #[test]
    fn picker_marks_days_with_data_and_commits_editor_on_open() {
        let mut s = new_session();
        // Data on today and yesterday; nothing on the 10th.
        s.tap_slot(0);
        s.note_edited("today");
        s.close_editor();
        s.prev_day();
        s.tap_slot(0);
        s.note_edited("yesterday");
        s.tap_slot(1); // blank draft, committed by open_picker
        s.open_picker();
        assert_eq!(s.editor(), None);
        assert_eq!(state_of(&s, 1), State::Empty);
        let p = s.picker_state().unwrap();
        let cell = |iso: &str| p.cells.iter().find(|c| c.iso == iso).unwrap().clone();
        assert_eq!(cell(TODAY).has_data, true);
        assert!(cell("2026-12-27").has_data);
        assert!(cell("2026-12-27").selected);
        assert!(!cell("2026-12-10").has_data);
        assert!(!cell("").has_data);
        assert!(cell("").disabled);
    }

    // ----- theme / backup / restore -----------------------------------------

    #[test]
    fn theme_cycles_and_commits_editor() {
        let mut s = new_session();
        assert_eq!(s.theme(), Theme::Original);
        s.tap_slot(0);
        s.note_edited("x");
        assert_eq!(s.cycle_theme(), Theme::Paper);
        assert_eq!(s.theme(), Theme::Paper);
        assert_eq!(s.editor(), None);
        assert_eq!(state_of(&s, 0), State::Done);
        assert_eq!(s.cycle_theme(), Theme::Dark);
        assert_eq!(s.cycle_theme(), Theme::Original);
        s.set_theme(Theme::Dark);
        assert_eq!(s.theme(), Theme::Dark);
        assert!(s.is_dirty());
    }

    #[test]
    fn backup_commits_editor_and_round_trips_through_restore() {
        let mut s = new_session();
        s.cycle_theme(); // Paper
        s.tap_slot(0);
        s.note_edited("Studied");
        s.set_editor_kind(State::Missed); // Done preserved
        s.note_edited("Phone");
        s.close_editor();
        s.tap_slot(1);
        s.note_edited("Walk");
        s.set_editor_kind(State::Missed); // Missed editor opens with a blank draft
        // Export while that blank Missed editor is open: the blank rule commits it,
        // so slot 1 ends Empty with only its Done note ("Walk") remembered.
        let json = s.export_backup("2026-12-28T12:00:00Z").unwrap();
        assert_eq!(s.editor(), None);
        assert_eq!(state_of(&s, 1), State::Empty);
        assert_eq!(notes_of(&s, 1), ("Walk".to_string(), String::new()));
        let parsed = decode_backup(&json).unwrap();
        assert_eq!(parsed.theme, Theme::Paper);
        assert_eq!(parsed.tracked_slots, 1);
        assert_eq!(parsed.day_count, 1);

        // A different session restores the backup.
        let mut other = new_session();
        other.set_theme(Theme::Dark);
        other.tap_slot(50);
        other.note_edited("unrelated");
        other.close_editor();
        let summary = other.restore_from_json(&json).unwrap();
        assert_eq!(summary, BackupSummary { days: 1, tracked_slots: 1 });
        assert_eq!(other.theme(), Theme::Paper);
        assert_eq!(other.view_date(), date(TODAY));
        assert_eq!(state_of(&other, 0), State::Missed);
        assert_eq!(notes_of(&other, 0), ("Studied".to_string(), "Phone".to_string()));
        assert_eq!(state_of(&other, 1), State::Empty);
        assert_eq!(notes_of(&other, 1), ("Walk".to_string(), String::new()));
        assert_eq!(state_of(&other, 50), State::Empty);
        assert_eq!(notes_of(&other, 50), (String::new(), String::new()));
        assert!(other.is_dirty());
        // Exported data equals what the original exported.
        assert_eq!(other.data(), s.data());
    }

    #[test]
    fn restore_replaces_everything_including_theme_and_clears_editor_and_picker() {
        let mut source = new_session();
        source.tap_slot(9);
        source.note_edited("source");
        source.close_editor();
        source.set_theme(Theme::Dark);
        let backup = decode_backup(&backup_json(&source)).unwrap();

        let mut target = new_session();
        target.tap_slot(10);
        target.note_edited("to be replaced");
        target.close_editor();
        target.prev_day();
        target.tap_slot(10);
        target.note_edited("older day");
        target.open_picker();
        // Open editor right before applying (apply_restore is only called after a confirm).
        target.close_picker();
        target.next_day();
        target.tap_slot(11);
        target.note_edited("draft");
        target.apply_restore(backup);
        assert_eq!(target.editor(), None);
        assert!(!target.is_picker_open());
        assert_eq!(target.view_date(), date(TODAY));
        assert_eq!(target.theme(), Theme::Dark);
        assert_eq!(target.data(), source.data());
        assert_eq!(target.data().days.len(), 1);
        assert_eq!(state_of(&target, 10), State::Empty);
        assert_eq!(state_of(&target, 9), State::Done);
    }

    #[test]
    fn invalid_restore_changes_nothing() {
        let mut s = new_session();
        s.tap_slot(0);
        s.note_edited("keep me");
        s.close_editor();
        s.set_theme(Theme::Paper);
        s.tap_slot(2);
        s.note_edited("draft in progress");
        // (editor still open)
        let before = s.data().clone();
        let view_before = s.view_date();
        for bad in [
            "",
            "not json",
            "{}",
            r#"{"format":"trkr-backup","version":1,"appVersion":"1.0","exportedAt":"x","theme":"original","days":{"bad-date":{}}}"#,
            r#"{"format":"trkr-backup","version":1,"appVersion":"1.0","exportedAt":"x","theme":"original","days":{"2026-12-01":{"0":{"state":"done","doneNote":""}}}}"#,
            r#"{"format":"trkr-backup","version":1,"appVersion":"1.0","exportedAt":"x","theme":"original","days":{"2026-12-01":{"60":{"state":"done","doneNote":"x"}}}}"#,
            r#"{"format":"trkr-data","version":1,"appVersion":"1.0","theme":"original","days":{}}"#,
        ] {
            let err = s.restore_from_json(bad).unwrap_err();
            assert!(!err.is_empty(), "expected an error message for {bad:?}");
            assert_eq!(s.data(), &before, "data must be untouched for {bad:?}");
            assert_eq!(s.view_date(), view_before);
            // Even the open editor survives a failed restore.
            assert_eq!(s.editor(), Some(Editor { slot: 2, kind: State::Done }));
            assert_eq!(s.editor_text(), "draft in progress");
        }
        // A valid restore still works afterwards.
        let good = backup_json(&new_session());
        assert!(s.restore_from_json(&good).is_ok());
        assert!(s.data().days.is_empty());
        assert_eq!(s.theme(), Theme::Original);
    }

    #[test]
    fn restore_rejects_backup_whose_colored_slot_lacks_note_atomically() {
        // Hand-written backup valid except for one slot missing its required note.
        let bad = r#"{
            "format":"trkr-backup","version":1,"appVersion":"9.9","exportedAt":"2026-12-28T12:00:00Z","theme":"paper",
            "days":{
                "2026-12-01":{"0":{"state":"done","doneNote":"ok","missedNote":""}},
                "2026-12-02":{"1":{"state":"missed","doneNote":"","missedNote":"   "}}
            }
        }"#;
        let mut s = new_session();
        s.tap_slot(0);
        s.note_edited("existing");
        s.close_editor();
        let before = s.data().clone();
        let err = s.restore_from_json(bad).unwrap_err();
        assert!(err.contains("no Missed note"), "{err}");
        assert_eq!(s.data(), &before);
    }

    // ----- clock ------------------------------------------------------------

    #[test]
    fn clock_tick_updates_now_slot_without_flicker() {
        let mut s = new_session();
        // 10:05 is slot ((10*60+5 - 360)/20) = 245/20 = 12 -> row 4 (10 AM), col 0.
        let views = s.slot_views();
        assert_eq!(views.iter().filter(|v| v.is_now).count(), 1);
        assert_eq!(views.iter().position(|v| v.is_now), Some(12));
        assert!(!s.clock_tick("2026-12-28T10:06:30")); // unparseable -> unchanged
        assert!(!s.clock_tick("2026-12-28T10:06")); // same slot -> unchanged
        assert!(!s.clock_tick("2026-12-28T10:19")); // same slot boundary -> unchanged
        assert!(s.clock_tick("2026-12-28T10:20")); // moves to slot 13
        assert!(!s.clock_tick("2026-12-28T10:25")); // same slot again
        assert!(s.clock_tick("2026-12-28T10:19")); // moves back to slot 12
        // 5:59 AM is before the schedule starts: no current slot at all.
        assert!(s.clock_tick("2026-12-28T05:59"));
        assert!(s.slot_views().iter().all(|v| !v.is_now));
        // Past view dates never show a current slot.
        let mut past = new_session();
        past.prev_day();
        assert!(past.slot_views().iter().all(|v| !v.is_now));
    }

    #[test]
    fn midnight_rollover_follows_today_and_commits_editor() {
        let mut s = new_session();
        s.tap_slot(0);
        s.note_edited("late work");
        s.tap_slot(1); // blank draft
        // 23:55 -> still today; the "now" marker moves to the last Slot.
        assert!(s.clock_tick("2026-12-28T23:55"));
        assert!(!s.clock_tick("2026-12-28T23:56")); // same Slot: nothing changes
        // Cross midnight: today becomes the 29th, and the view follows.
        assert!(s.clock_tick("2026-12-29T00:01"));
        assert_eq!(s.today(), date("2026-12-29"));
        assert_eq!(s.view_date(), date("2026-12-29"));
        assert_eq!(s.editor(), None);
        assert_eq!(s.relative_day_label(), "Today");
        assert!(!s.can_go_next());
        // Yesterday's record was committed with the blank rule.
        s.prev_day();
        assert_eq!(s.view_date(), date(TODAY));
        assert_eq!(state_of(&s, 0), State::Done);
        assert_eq!(notes_of(&s, 0).0, "late work");
        assert_eq!(state_of(&s, 1), State::Empty);
    }

    #[test]
    fn midnight_rollover_keeps_a_past_day_on_screen() {
        let mut s = new_session();
        s.prev_day();
        s.prev_day(); // 2026-12-26
        s.tap_slot(0);
        s.note_edited("old day note");
        // Rollover while viewing a past day: stay on the 26th, editor untouched.
        assert!(s.clock_tick("2026-12-29T00:01"));
        assert_eq!(s.today(), date("2026-12-29"));
        assert_eq!(s.view_date(), date("2026-12-26"));
        assert_eq!(s.editor(), Some(Editor { slot: 0, kind: State::Done }));
        assert_eq!(s.editor_text(), "old day note");
        assert_eq!(s.relative_day_label(), "Past day");
        assert!(s.can_go_next());
    }

    #[test]
    fn clock_moving_backwards_clamps_the_view_to_the_new_today() {
        let mut s = new_session();
        s.tap_slot(0);
        s.note_edited("on the 28th");
        s.close_editor();
        // Device date corrected back to the 27th: the 28th is now in the future.
        assert!(s.clock_tick("2026-12-27T18:00"));
        assert_eq!(s.today(), date("2026-12-27"));
        assert_eq!(s.view_date(), date("2026-12-27"));
        assert!(!s.can_go_next());
        // The 28th's record is kept in storage (just not reachable yet).
        assert!(s.data().days.contains_key("2026-12-28"));
    }

    #[test]
    fn open_picker_month_is_clamped_when_today_moves_back() {
        let mut s = new_session();
        s.open_picker();
        assert!(s.picker_state().unwrap().can_next == false);
        // Clock moves back to November: the picker showing December must move too.
        assert!(s.clock_tick("2026-11-30T09:00"));
        let p = s.picker_state().unwrap();
        assert_eq!(p.title, "November 2026");
        assert!(!p.can_next);
    }

    // ----- previews ---------------------------------------------------------

    #[test]
    fn previews_are_single_line_trimmed_and_capped() {
        let mut s = new_session();
        s.tap_slot(30);
        s.note_edited("  line one\n\nline\ttwo   ");
        assert_eq!(view_of(&s, 30).preview, "", "hidden while editing");
        s.close_editor();
        assert_eq!(view_of(&s, 30).preview, "line one line two");

        s.tap_preview(30);
        let long = format!("  {}  ", "word ".repeat(100));
        s.note_edited(&long);
        s.close_editor();
        let preview = view_of(&s, 30).preview;
        assert!(preview.chars().count() <= PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'));
        assert!(!preview.contains('\n'));
        // The stored note is not truncated to preview length.
        assert!(notes_of(&s, 30).0.len() > PREVIEW_CHARS);
    }

    #[test]
    fn each_slot_has_independent_state_and_notes() {
        let mut s = new_session();
        for i in 0..SLOT_COUNT as u8 {
            s.tap_slot(i);
            s.note_edited(&format!("note {i}"));
            s.close_editor();
        }
        for i in 0..SLOT_COUNT as u8 {
            assert_eq!(state_of(&s, i), State::Done);
            assert_eq!(notes_of(&s, i).0, format!("note {i}"));
        }
        assert_eq!(s.data().days[TODAY].slots.len(), SLOT_COUNT);
        // State changes stay per-slot.
        s.tap_slot(17);
        s.set_editor_kind(State::Missed);
        s.tap_preview(17); // no-op target: same slot editing
        assert_eq!(s.slot_state(17), State::Missed);
        assert_eq!(notes_of(&s, 17).0, "note 17");
        assert_eq!(notes_of(&s, 17).1, "");
        assert_eq!(state_of(&s, 16), State::Done);
        // Out-of-range indices are ignored.
        s.tap_slot(54);
        s.tap_preview(200);
        s.note_edited("still slot 17");
        s.close_editor();
        assert_eq!(notes_of(&s, 17).1, "still slot 17");
    }

    #[test]
    fn encode_backup_ignores_invalid_dates_never_created_by_session() {
        // Session only ever writes supported canonical dates; direct data is the
        // store's concern. This test just documents that 54 slots round-trip.
        let mut s = new_session();
        for i in 0..SLOT_COUNT as u8 {
            s.tap_slot(i);
            s.note_edited("x");
            s.close_editor();
        }
        let json = backup_json(&s);
        let backup = decode_backup(&json).unwrap();
        assert_eq!(backup.days[&TODAY.to_string()].slots.len(), SLOT_COUNT);
        assert_eq!(backup.tracked_slots, SLOT_COUNT);
    }
}
