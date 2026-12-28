//! Core domain types for TRKR.
//!
//! Vocabulary (see `GLOSSARY.md`):
//! * **Day** – one calendar date with its own independent record.
//! * **Hour row** – one of 18 rows, from 6 AM to midnight.
//! * **Slot** – one of 3 twenty-minute boxes inside an Hour row
//!   (`:00–:20`, `:20–:40`, `:40–:00`).
//! * **Slot state** – Empty → Done (green) → Missed (red) → Empty.
//! * **Done note** / **Missed note** – two separate, remembered notes per Slot.
//!
//! Invariant: a Slot in Done or Missed state always has a non-blank note for
//! that state once an edit is committed. While the editor is open for a slot,
//! the Session may temporarily hold a blank note for the edited state; closing
//! the editor (or switching away) reverts such a Slot to Empty and clears that
//! state's note.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Number of Hour rows on every Day (6 AM … 11 PM start hours).
pub const HOUR_COUNT: usize = 18;
/// Number of Slots per Hour row.
pub const SLOTS_PER_HOUR: usize = 3;
/// Total number of Slots on a Day.
pub const SLOT_COUNT: usize = HOUR_COUNT * SLOTS_PER_HOUR;
/// First hour of the schedule (6 AM).
pub const FIRST_HOUR: u32 = 6;
/// Maximum number of characters accepted in one note (typed or restored).
pub const MAX_NOTE_CHARS: usize = 4000;
/// Maximum number of Days accepted in a backup or data file.
pub const MAX_DAYS: usize = 20_000;

/// Slot state. Serialized in JSON as `"empty"`, `"done"` or `"missed"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Empty,
    Done,
    Missed,
}

impl State {
    /// Value passed to the UI layer (0 empty, 1 done, 2 missed).
    pub fn as_int(self) -> i32 {
        match self {
            State::Empty => 0,
            State::Done => 1,
            State::Missed => 2,
        }
    }
}

/// One 20-minute Slot with its state and both remembered notes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Slot {
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub done_note: String,
    #[serde(default)]
    pub missed_note: String,
}

impl Slot {
    /// Note belonging to `state` (an empty string for [`State::Empty`]).
    pub fn note(&self, state: State) -> &str {
        match state {
            State::Done => &self.done_note,
            State::Missed => &self.missed_note,
            State::Empty => "",
        }
    }

    /// Mutable access to the note belonging to `state`.
    pub fn note_mut(&mut self, state: State) -> Option<&mut String> {
        match state {
            State::Done => Some(&mut self.done_note),
            State::Missed => Some(&mut self.missed_note),
            State::Empty => None,
        }
    }

    /// A Slot in this shape carries no information and can be dropped from storage.
    pub fn is_prunable(&self) -> bool {
        self.state == State::Empty && self.done_note.is_empty() && self.missed_note.is_empty()
    }
}

/// One Day: sparse map from Slot index (0..54) to Slot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DayData {
    #[serde(default)]
    pub slots: BTreeMap<u8, Slot>,
}

/// Visual theme. Green/red (Done/Missed) are fixed across all themes; the
/// remaining palette comes from the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Original,
    Paper,
    Dark,
}

impl Theme {
    pub fn as_int(self) -> i32 {
        match self {
            Theme::Original => 0,
            Theme::Paper => 1,
            Theme::Dark => 2,
        }
    }

    pub fn from_int(value: i32) -> Option<Theme> {
        match value {
            0 => Some(Theme::Original),
            1 => Some(Theme::Paper),
            2 => Some(Theme::Dark),
            _ => None,
        }
    }

    /// Next theme in the tap-to-cycle order: Original → Paper → Dark → Original.
    pub fn next(self) -> Theme {
        match self {
            Theme::Original => Theme::Paper,
            Theme::Paper => Theme::Dark,
            Theme::Dark => Theme::Original,
        }
    }

    /// Human-readable name shown in the UI ("Original", "Paper", "Dark").
    pub fn label(self) -> &'static str {
        match self {
            Theme::Original => "Original",
            Theme::Paper => "Paper",
            Theme::Dark => "Dark",
        }
    }
}

/// Everything TRKR persists (the whole tracker).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackerData {
    pub theme: Theme,
    /// Keyed by canonical ISO date (`YYYY-MM-DD`). Days without data are absent.
    pub days: BTreeMap<String, DayData>,
}

/// Where an editor belongs: which Slot, and which of its two notes is edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Editor {
    pub slot: u8,
    /// Either [`State::Done`] or [`State::Missed`].
    pub kind: State,
}

/// Index of the Hour row (0..18) that contains `slot`.
pub fn slot_row(slot: usize) -> usize {
    slot / SLOTS_PER_HOUR
}

/// Index of the Slot column (0..3) inside its Hour row.
pub fn slot_col(slot: usize) -> usize {
    slot % SLOTS_PER_HOUR
}

/// Start minute of `slot`, counted from midnight (6:00 AM = 360).
pub fn slot_start_minute(slot: usize) -> u32 {
    FIRST_HOUR * 60 + slot as u32 * 20
}

fn meridiem(total_minutes: u32) -> &'static str {
    if (total_minutes / 720) % 2 == 0 {
        "AM"
    } else {
        "PM"
    }
}

/// "6:00", "12:00", "11:40" — 12-hour clock without AM/PM.
fn clock_12h(total_minutes: u32) -> String {
    let t = total_minutes % (24 * 60);
    let hour24 = t / 60;
    let minute = t % 60;
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    format!("{}:{:02}", hour12, minute)
}

/// Hour number without minutes ("6", "12", "11") for the big label.
fn hour_12h(total_minutes: u32) -> u32 {
    match (total_minutes / 60) % 12 {
        0 => 12,
        h => h,
    }
}

/// Big label on the right of an Hour row: "6 AM", "12 PM", "11 PM".
pub fn hour_title(row: usize) -> String {
    let start = (FIRST_HOUR + row as u32) * 60;
    format!("{} {}", hour_12h(start), meridiem(start))
}

/// Small label under the hour title: "6:00–7:00", "11:00–12:00".
pub fn hour_range(row: usize) -> String {
    let start = (FIRST_HOUR + row as u32) * 60;
    format!("{}–{}", clock_12h(start), clock_12h(start + 60))
}

/// Time range of a Slot as shown in the editor header:
/// "6:00–6:20 AM", "11:40 AM–12:00 PM", "11:40 PM–12:00 AM".
pub fn slot_range_label(slot: usize) -> String {
    let start = slot_start_minute(slot);
    let end = start + 20;
    if meridiem(start) == meridiem(end) {
        format!("{}–{} {}", clock_12h(start), clock_12h(end), meridiem(start))
    } else {
        format!(
            "{} {}–{} {}",
            clock_12h(start),
            meridiem(start),
            clock_12h(end),
            meridiem(end)
        )
    }
}

/// Title of the inline editor: "Done · 6:00–6:20 AM" / "Missed · 6:00–6:20 AM".
pub fn editor_label(kind: State, slot: usize) -> String {
    let word = match kind {
        State::Done => "Done",
        State::Missed => "Missed",
        State::Empty => "",
    };
    format!("{} · {}", word, slot_range_label(slot))
}

/// Placeholder text shown inside the note editor.
pub fn editor_hint(kind: State) -> &'static str {
    match kind {
        State::Done => "What did you do in these 20 minutes?",
        State::Missed => "What did you do instead, or not do? (e.g. phone, lying around)",
        State::Empty => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_indices() {
        assert_eq!(SLOT_COUNT, 54);
        assert_eq!(slot_row(0), 0);
        assert_eq!(slot_col(0), 0);
        assert_eq!(slot_row(2), 0);
        assert_eq!(slot_row(3), 1);
        assert_eq!(slot_row(53), 17);
        assert_eq!(slot_col(53), 2);
        assert_eq!(slot_start_minute(0), 6 * 60);
        assert_eq!(slot_start_minute(2), 6 * 60 + 40);
        assert_eq!(slot_start_minute(53), 23 * 60 + 40);
    }

    #[test]
    fn hour_labels_cover_six_am_to_midnight() {
        assert_eq!(hour_title(0), "6 AM");
        assert_eq!(hour_title(5), "11 AM");
        assert_eq!(hour_title(6), "12 PM");
        assert_eq!(hour_title(7), "1 PM");
        assert_eq!(hour_title(17), "11 PM");
        assert_eq!(hour_range(0), "6:00–7:00");
        assert_eq!(hour_range(6), "12:00–1:00");
        assert_eq!(hour_range(17), "11:00–12:00");
    }

    #[test]
    fn slot_range_labels() {
        assert_eq!(slot_range_label(0), "6:00–6:20 AM");
        assert_eq!(slot_range_label(1), "6:20–6:40 AM");
        assert_eq!(slot_range_label(2), "6:40–7:00 AM");
        // 11:40 AM – 12:00 PM crosses noon.
        let noon_crossing = (12 * 60 - 20 - 6 * 60) / 20; // slot starting 11:40 AM
        assert_eq!(slot_range_label(noon_crossing), "11:40 AM–12:00 PM");
        // Last slot of the day: 11:40 PM – 12:00 AM.
        assert_eq!(slot_range_label(53), "11:40 PM–12:00 AM");
        // 12:00 PM – 12:20 PM is slot 18.
        let noon = (12 * 60 - 6 * 60) / 20;
        assert_eq!(noon, 18);
        assert_eq!(slot_range_label(noon), "12:00–12:20 PM");
        assert_eq!(slot_range_label(noon + 3), "1:00–1:20 PM");
    }

    #[test]
    fn editor_labels_and_hints() {
        assert_eq!(editor_label(State::Done, 0), "Done · 6:00–6:20 AM");
        assert_eq!(
            editor_label(State::Missed, 53),
            "Missed · 11:40 PM–12:00 AM"
        );
        assert!(editor_hint(State::Done).contains("did you do"));
        assert!(editor_hint(State::Missed).contains("instead"));
        assert_eq!(editor_hint(State::Empty), "");
    }

    #[test]
    fn slot_serde_round_trip_and_unknown_field_rejection() {
        let slot = Slot {
            state: State::Done,
            done_note: "Studied".into(),
            missed_note: "".into(),
        };
        let json = serde_json::to_string(&slot).unwrap();
        assert_eq!(
            json,
            r#"{"state":"done","doneNote":"Studied","missedNote":""}"#
        );
        let back: Slot = serde_json::from_str(&json).unwrap();
        assert_eq!(back, slot);
        // Missing optional fields default.
        let minimal: Slot = serde_json::from_str(r#"{"state":"missed","missedNote":"phone"}"#).unwrap();
        assert_eq!(minimal.state, State::Missed);
        assert!(minimal.done_note.is_empty());
        // Unknown fields are rejected.
        assert!(serde_json::from_str::<Slot>(r#"{"state":"done","note":"x"}"#).is_err());
        // Unknown state is rejected.
        assert!(serde_json::from_str::<Slot>(r#"{"state":"later"}"#).is_err());
    }
}
