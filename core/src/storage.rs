//! On-disk formats and the file store.
//!
//! TRKR uses two JSON documents that share one envelope shape:
//!
//! * **Data file** (`format: "trkr-data"`): written automatically to
//!   `<app data dir>/trkr-data.json` after every change.
//! * **Backup file** (`format: "trkr-backup"`): written manually through the
//!   Android save sheet and read back through Restore. It adds `exportedAt`.
//!
//! ```json
//! {
//!   "format": "trkr-backup",
//!   "version": 1,
//!   "appVersion": "1.0",
//!   "exportedAt": "2026-12-28T12:00:00Z",
//!   "theme": "original",
//!   "days": {
//!     "2026-12-28": {
//!       "0": { "state": "done", "doneNote": "Studied", "missedNote": "" }
//!     }
//!   }
//! }
//! ```
//!
//! Restore validation is strict: a backup with an unknown format marker,
//! unsupported version, bad date, out-of-range slot, unknown state, a colored
//! slot without its note, or oversized notes/days is rejected as a whole and
//! the current data is left untouched. The internal data reader is forgiving
//! about one thing only: a colored slot whose note is blank normalizes to
//! Empty (that is the blank-note rule applied to a snapshot taken mid-edit).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::date::Date;
use crate::model::{
    DayData, Slot, State, Theme, TrackerData, MAX_DAYS, MAX_NOTE_CHARS, SLOT_COUNT,
};

/// Version of TRKR that writes these files.
pub const APP_VERSION: &str = "1.0";
/// `format` marker of backup files.
pub const BACKUP_FORMAT: &str = "trkr-backup";
/// `format` marker of the internal data file.
pub const DATA_FORMAT: &str = "trkr-data";
/// Current envelope version.
pub const FORMAT_VERSION: u32 = 1;
/// Largest backup file accepted by Restore (16 MB).
pub const MAX_BACKUP_BYTES: usize = 16 * 1024 * 1024;
/// Largest internal data file TRKR is willing to read (32 MB).
pub const MAX_DATA_BYTES: usize = 32 * 1024 * 1024;
/// Oldest date TRKR accepts (`Date::new(1970, 1, 1)`), duplicated here for messages.
const MIN_YEAR: i32 = 1970;
const MAX_YEAR: i32 = 2100;

/// The JSON envelope shared by the data file and backups.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Envelope {
    format: String,
    version: u32,
    app_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exported_at: Option<String>,
    theme: Theme,
    days: BTreeMap<String, BTreeMap<String, Slot>>,
}

/// A fully validated backup, ready to be applied after the user confirms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    pub exported_at: String,
    pub theme: Theme,
    pub days: BTreeMap<String, DayData>,
    /// Number of Days that carry at least one Slot.
    pub day_count: usize,
    /// Number of Slots that are currently colored (Done or Missed).
    pub tracked_slots: usize,
}

/// Small summary of a backup, shown in the restore confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackupSummary {
    pub days: usize,
    pub tracked_slots: usize,
}

impl Backup {
    pub fn summary(&self) -> BackupSummary {
        BackupSummary {
            days: self.day_count,
            tracked_slots: self.tracked_slots,
        }
    }
}

fn clip(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

fn parse_envelope(json: &str, max_bytes: usize, too_large: &str) -> Result<Envelope, String> {
    if json.len() > max_bytes {
        return Err(too_large.to_string());
    }
    serde_json::from_str(json).map_err(|e| match e.classify() {
        serde_json::error::Category::Syntax | serde_json::error::Category::Eof => {
            "This file isn't valid JSON, so it can't be a TRKR backup.".to_string()
        }
        _ => "This file isn't a TRKR backup (some fields are missing or have unexpected values)."
            .to_string(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Internal data: colored slots with a blank note normalize to Empty.
    Data,
    /// Backups: colored slots with a blank note are rejected.
    Backup,
}

fn check_note_len(note: &str, date: Date, idx: u8, which: &str) -> Result<(), String> {
    if note.chars().count() > MAX_NOTE_CHARS {
        return Err(format!(
            "The {} note for {} on {} is longer than {} characters.",
            which.to_lowercase(),
            crate::model::slot_range_label(idx as usize),
            date.short_label(),
            MAX_NOTE_CHARS
        ));
    }
    Ok(())
}

/// Validates the raw `days` map and converts it to [`DayData`].
/// Returns the normalized days and the number of colored slots.
fn collect_days(
    raw: BTreeMap<String, BTreeMap<String, Slot>>,
    mode: Mode,
) -> Result<(BTreeMap<String, DayData>, usize), String> {
    if raw.len() > MAX_DAYS {
        return Err(format!(
            "The file contains too many days (the limit is {MAX_DAYS})."
        ));
    }
    let mut days = BTreeMap::new();
    let mut tracked = 0usize;

    for (date_key, raw_slots) in raw {
        let date = match Date::parse_iso(&date_key) {
            Some(d) if d.year >= MIN_YEAR && d.year <= MAX_YEAR => d,
            _ => {
                return Err(format!(
                    "The file contains an invalid date: \"{}\".",
                    clip(&date_key, 24)
                ));
            }
        };
        if raw_slots.len() > SLOT_COUNT {
            return Err(format!("{} has too many slots.", date.short_label()));
        }
        let mut slots: BTreeMap<u8, Slot> = BTreeMap::new();
        for (slot_key, mut slot) in raw_slots {
            let parsed = slot_key.parse::<u8>().ok().filter(|idx| {
                (*idx as usize) < SLOT_COUNT && *slot_key == idx.to_string()
            });
            let Some(idx) = parsed else {
                return Err(format!(
                    "{} has an invalid slot number \"{}\".",
                    date.short_label(),
                    clip(&slot_key, 12)
                ));
            };

            check_note_len(&slot.done_note, date, idx, "Done")?;
            check_note_len(&slot.missed_note, date, idx, "Missed")?;

            match slot.state {
                State::Done => {
                    if slot.done_note.trim().is_empty() {
                        match mode {
                            Mode::Backup => {
                                return Err(format!(
                                    "{} is marked Done at {} but has no Done note.",
                                    date.short_label(),
                                    crate::model::slot_range_label(idx as usize)
                                ));
                            }
                            Mode::Data => {
                                slot.state = State::Empty;
                                slot.done_note.clear();
                            }
                        }
                    }
                }
                State::Missed => {
                    if slot.missed_note.trim().is_empty() {
                        match mode {
                            Mode::Backup => {
                                return Err(format!(
                                    "{} is marked Missed at {} but has no Missed note.",
                                    date.short_label(),
                                    crate::model::slot_range_label(idx as usize)
                                ));
                            }
                            Mode::Data => {
                                slot.state = State::Empty;
                                slot.missed_note.clear();
                            }
                        }
                    }
                }
                State::Empty => {}
            }

            // Canonicalize surviving notes by trimming the outer whitespace.
            slot.done_note = slot.done_note.trim().to_string();
            slot.missed_note = slot.missed_note.trim().to_string();

            if slot.state != State::Empty {
                tracked += 1;
            }
            if !slot.is_prunable() {
                slots.insert(idx, slot);
            }
        }
        if !slots.is_empty() {
            days.insert(date_key, DayData { slots });
        }
    }
    Ok((days, tracked))
}

fn envelope_from_data(
    data: &TrackerData,
    format: &str,
    exported_at: Option<String>,
) -> Result<String, String> {
    let mut days: BTreeMap<String, BTreeMap<String, Slot>> = BTreeMap::new();
    for (date_key, day) in &data.days {
        let mut slots = BTreeMap::new();
        for (idx, slot) in &day.slots {
            let mut s = slot.clone();
            // Never persist a colored slot without its note (blank-note rule).
            if s.state == State::Done && s.done_note.trim().is_empty() {
                s.state = State::Empty;
                s.done_note.clear();
            }
            if s.state == State::Missed && s.missed_note.trim().is_empty() {
                s.state = State::Empty;
                s.missed_note.clear();
            }
            if !s.is_prunable() {
                slots.insert(idx.to_string(), s);
            }
        }
        if !slots.is_empty() {
            days.insert(date_key.clone(), slots);
        }
    }
    let envelope = Envelope {
        format: format.to_string(),
        version: FORMAT_VERSION,
        app_version: APP_VERSION.to_string(),
        exported_at,
        theme: data.theme,
        days,
    };
    serde_json::to_string(&envelope).map_err(|e| format!("Couldn't prepare the file: {e}"))
}

/// Encodes the internal data file. Colored slots with a blank note (possible
/// only while an editor is open) are written as Empty, matching the blank rule.
pub fn encode_data(data: &TrackerData) -> Result<String, String> {
    envelope_from_data(data, DATA_FORMAT, None)
}

/// Decodes the internal data file. Structural problems are errors; colored
/// slots with a blank note are normalized to Empty.
pub fn decode_data(json: &str) -> Result<TrackerData, String> {
    let envelope = parse_envelope(
        json,
        MAX_DATA_BYTES,
        "The saved data file is larger than expected.",
    )?;
    if envelope.format != DATA_FORMAT {
        return Err("Not a TRKR data file.".to_string());
    }
    if envelope.version != FORMAT_VERSION {
        return Err(format!("Unsupported data file version {}.", envelope.version));
    }
    let (days, _) = collect_days(envelope.days, Mode::Data)?;
    Ok(TrackerData {
        theme: envelope.theme,
        days,
    })
}

/// Encodes a backup. The caller must have committed any open editor first.
pub fn encode_backup(data: &TrackerData, exported_at: &str) -> Result<String, String> {
    envelope_from_data(data, BACKUP_FORMAT, Some(exported_at.to_string()))
}

/// Parses and strictly validates a backup file. Nothing is modified here;
/// the returned [`Backup`] can be applied after the user confirms.
pub fn decode_backup(json: &str) -> Result<Backup, String> {
    let envelope = parse_envelope(
        json,
        MAX_BACKUP_BYTES,
        "This file is too large to be a TRKR backup (the limit is 16 MB).",
    )?;
    if envelope.format == DATA_FORMAT {
        return Err(
            "This is TRKR's internal data file, not a backup. Choose a file created with Backup."
                .to_string(),
        );
    }
    if envelope.format != BACKUP_FORMAT {
        return Err(
            "This file isn't a TRKR backup (it doesn't have the TRKR backup marker).".to_string(),
        );
    }
    if envelope.version != FORMAT_VERSION {
        return Err(format!(
            "This backup uses format version {}, but this app can only restore version {} backups.",
            envelope.version, FORMAT_VERSION
        ));
    }
    if envelope.app_version.trim().is_empty() || envelope.app_version.chars().count() > 32 {
        return Err("This backup has an invalid app version field.".to_string());
    }
    let exported_at = envelope
        .exported_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 64)
        .ok_or_else(|| "This backup is missing its creation time, so it may be damaged.".to_string())?
        .to_string();

    let (days, tracked_slots) = collect_days(envelope.days, Mode::Backup)?;
    let day_count = days.len();
    Ok(Backup {
        exported_at,
        theme: envelope.theme,
        days,
        day_count,
        tracked_slots,
    })
}

// ---------------------------------------------------------------------------
// File store
// ---------------------------------------------------------------------------

/// Result of reading the data file at startup.
#[derive(Debug)]
pub struct Loaded {
    pub data: TrackerData,
    /// User-facing warning when the main file was unreadable.
    pub warning: Option<String>,
}

/// Reads and writes `trkr-data.json` inside the app's private data directory.
/// Keeps the previous good file as `trkr-data.json.bak`.
#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    pub fn data_path(&self) -> PathBuf {
        self.dir.join("trkr-data.json")
    }

    pub fn bak_path(&self) -> PathBuf {
        self.dir.join("trkr-data.json.bak")
    }

    pub fn corrupt_path(&self) -> PathBuf {
        self.dir.join("trkr-data.json.corrupt")
    }

    fn tmp_path(&self) -> PathBuf {
        self.dir.join("trkr-data.json.tmp")
    }

    fn read_and_decode(path: &Path) -> Result<Option<TrackerData>, String> {
        match fs::read_to_string(path) {
            Ok(text) => decode_data(&text).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Couldn't read {}: {e}", path.display())),
        }
    }

    /// Loads the saved data. A missing file means "fresh install" (no warning).
    /// If the main file is unreadable the `.bak` copy is tried; if that fails
    /// too, the app starts fresh with a warning and the bad file is kept as
    /// `trkr-data.json.corrupt` instead of being overwritten.
    pub fn load(&self) -> Loaded {
        match Self::read_and_decode(&self.data_path()) {
            Ok(Some(data)) => Loaded {
                data,
                warning: None,
            },
            Ok(None) => {
                // No main file: use a leftover .bak if it is valid, otherwise fresh.
                match Self::read_and_decode(&self.bak_path()) {
                    Ok(Some(data)) => Loaded {
                        data,
                        warning: None,
                    },
                    _ => Loaded {
                        data: TrackerData::default(),
                        warning: None,
                    },
                }
            }
            Err(_) => {
                if let Ok(Some(data)) = Self::read_and_decode(&self.bak_path()) {
                    // Quarantine the bad main file, then rewrite a good one.
                    let _ = fs::remove_file(self.data_path());
                    let _ = self.save(&data);
                    Loaded {
                        data,
                        warning: Some(
                            "Your latest save couldn't be read, so TRKR restored the previous saved copy."
                                .to_string(),
                        ),
                    }
                } else {
                    if self.data_path().exists() {
                        let _ = fs::rename(self.data_path(), self.corrupt_path());
                    }
                    Loaded {
                        data: TrackerData::default(),
                        warning: Some(
                            "Saved data couldn't be read, so TRKR started fresh. The old file was kept as trkr-data.json.corrupt."
                                .to_string(),
                        ),
                    }
                }
            }
        }
    }

    /// Writes the data atomically: encode → temp file → fsync → keep previous
    /// file as `.bak` → rename temp over the main file.
    pub fn save(&self, data: &TrackerData) -> Result<(), String> {
        let json = encode_data(data)?;
        fs::create_dir_all(&self.dir)
            .map_err(|e| format!("Couldn't create the data folder: {e}"))?;
        let tmp = self.tmp_path();
        {
            let mut file = fs::File::create(&tmp)
                .map_err(|e| format!("Couldn't create the save file: {e}"))?;
            file.write_all(json.as_bytes())
                .map_err(|e| format!("Couldn't write the save file: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("Couldn't flush the save file: {e}"))?;
        }
        let main = self.data_path();
        if main.exists() {
            // Best effort: the old .bak stays valid if this copy fails.
            let _ = fs::copy(&main, self.bak_path());
        }
        fs::rename(&tmp, &main).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("Couldn't finish saving data: {e}")
        })?;
        // Make the rename durable on Linux/Android (best effort on other OSes).
        #[cfg(unix)]
        if let Ok(dir) = fs::File::open(&self.dir) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{slot_range_label, SLOTS_PER_HOUR};
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_store(tag: &str) -> Store {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "trkr-core-test-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        Store::new(dir)
    }

    fn slot(state: State, done: &str, missed: &str) -> Slot {
        Slot {
            state,
            done_note: done.into(),
            missed_note: missed.into(),
        }
    }

    fn sample_data() -> TrackerData {
        let mut data = TrackerData {
            theme: Theme::Paper,
            days: BTreeMap::new(),
        };
        let mut day = DayData::default();
        day.slots
            .insert(0, slot(State::Done, "Studied maths", ""));
        day.slots
            .insert(1, slot(State::Missed, "", "Was on the phone"));
        day.slots
            .insert(SLOT_COUNT as u8 - 1, slot(State::Empty, "old done", "old missed"));
        data.days.insert("2026-12-28".into(), day);
        data
    }

    #[test]
    fn backup_round_trip_preserves_everything() {
        let data = sample_data();
        let json = encode_backup(&data, "2026-12-28T12:00:00Z").unwrap();
        // Spot-check the wire format.
        assert!(json.contains(r#""format":"trkr-backup""#));
        assert!(json.contains(r#""version":1"#));
        assert!(json.contains(r#""appVersion":"1.0""#));
        assert!(json.contains(r#""exportedAt":"2026-12-28T12:00:00Z""#));
        assert!(json.contains(r#""theme":"paper""#));
        assert!(json.contains(r#""0":{"state":"done","doneNote":"Studied maths","missedNote":""}"#));

        let backup = decode_backup(&json).unwrap();
        assert_eq!(backup.theme, Theme::Paper);
        assert_eq!(backup.exported_at, "2026-12-28T12:00:00Z");
        assert_eq!(backup.day_count, 1);
        assert_eq!(backup.tracked_slots, 2);
        assert_eq!(backup.days, data.days);
        assert_eq!(backup.summary(), BackupSummary { days: 1, tracked_slots: 2 });
    }

    #[test]
    fn empty_tracker_round_trips() {
        let data = TrackerData::default();
        let json = encode_backup(&data, "2026-01-01T00:00:00Z").unwrap();
        let backup = decode_backup(&json).unwrap();
        assert_eq!(backup.theme, Theme::Original);
        assert!(backup.days.is_empty());
        assert_eq!(backup.day_count, 0);
        assert_eq!(backup.tracked_slots, 0);
    }

    #[test]
    fn data_file_round_trip() {
        let data = sample_data();
        let json = encode_data(&data).unwrap();
        assert!(json.contains(r#""format":"trkr-data""#));
        assert!(!json.contains("exportedAt"));
        let back = decode_data(&json).unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn backup_rejects_wrong_format_and_version() {
        let data = sample_data();
        let backup_json = encode_backup(&data, "2026-12-28T12:00:00Z").unwrap();
        // A data file is not a backup.
        let data_json = encode_data(&data).unwrap();
        let err = decode_backup(&data_json).unwrap_err();
        assert!(err.contains("internal data file"), "{err}");
        // Random JSON object without the marker.
        let err = decode_backup(r#"{"hello":"world"}"#).unwrap_err();
        assert!(err.contains("TRKR backup"), "{err}");
        // Wrong marker.
        let err = decode_backup(&backup_json.replace("trkr-backup", "other-app")).unwrap_err();
        assert!(err.contains("backup marker"), "{err}");
        // Future version.
        let err = decode_backup(&backup_json.replace(r#""version":1"#, r#""version":2"#)).unwrap_err();
        assert!(err.contains("format version 2"), "{err}");
        // Missing exportedAt.
        let err = decode_backup(
            &backup_json.replace(r#","exportedAt":"2026-12-28T12:00:00Z""#, ""),
        )
        .unwrap_err();
        assert!(err.contains("creation time"), "{err}");
    }

    #[test]
    fn backup_rejects_garbage_and_truncated_json() {
        for bad in ["", "   ", "not json at all", "{", "[]", "null", "\"str\"", "123"] {
            let err = decode_backup(bad).unwrap_err();
            assert!(err.contains("TRKR backup"), "for {bad:?}: {err}");
        }
        let json = encode_backup(&sample_data(), "2026-12-28T12:00:00Z").unwrap();
        let truncated = &json[..json.len() / 2];
        assert!(decode_backup(truncated).is_err());
    }

    #[test]
    fn backup_rejects_extra_or_missing_fields() {
        let json = encode_backup(&sample_data(), "2026-12-28T12:00:00Z").unwrap();
        // Extra top-level field.
        let extra = json.replacen('{', r#"{"extra":1,"#, 1);
        assert!(decode_backup(&extra).is_err());
        // Missing theme.
        let no_theme = json.replace(r#""theme":"paper","#, "");
        assert!(decode_backup(&no_theme).is_err());
        // Unknown state.
        let bad_state = json.replace(r#""state":"done""#, r#""state":"later""#);
        assert!(decode_backup(&bad_state).is_err());
        // Unknown slot field.
        let bad_field = json.replace(r#""doneNote":"Studied maths""#, r#""doneNote":"Studied maths","note":"x""#);
        assert!(decode_backup(&bad_field).is_err());
    }

    #[test]
    fn backup_rejects_bad_dates_and_slots() {
        let base = encode_backup(&sample_data(), "2026-12-28T12:00:00Z").unwrap();
        // Invalid calendar date.
        let bad = base.replace("2026-12-28\"", "2026-02-30\"");
        let err = decode_backup(&bad).unwrap_err();
        assert!(err.contains("invalid date"), "{err}");
        // Non-canonical date key.
        let bad = base.replace("2026-12-28\"", "2026-12-28 \"");
        assert!(decode_backup(&bad).is_err());
        // Slot 54 is out of range.
        let bad = base.replace(r#""53":{"state""#, r#""54":{"state""#);
        let err = decode_backup(&bad).unwrap_err();
        assert!(err.contains("invalid slot number"), "{err}");
        // Non-canonical slot key.
        let bad = base.replace(r#""0":{"state""#, r#""00":{"state""#);
        let err = decode_backup(&bad).unwrap_err();
        assert!(err.contains("invalid slot number"), "{err}");
        // Slot key that is not a number.
        let bad = base.replace(r#""0":{"state""#, r#""x":{"state""#);
        assert!(decode_backup(&bad).is_err());
        // Date out of supported range.
        let bad = base.replace("2026-12-28", "1969-12-31");
        let err = decode_backup(&bad).unwrap_err();
        assert!(err.contains("invalid date"), "{err}");
        let bad = base.replace("2026-12-28", "2101-01-01");
        assert!(decode_backup(&bad).is_err());
    }

    #[test]
    fn backup_rejects_colored_slot_without_its_note() {
        let json = encode_backup(&sample_data(), "2026-12-28T12:00:00Z").unwrap();
        // Done slot with whitespace-only done note.
        let bad = json.replace(r#""doneNote":"Studied maths""#, r#""doneNote":"   ""#);
        let err = decode_backup(&bad).unwrap_err();
        assert!(err.contains("marked Done"), "{err}");
        assert!(err.contains("no Done note"), "{err}");
        // Missed slot with empty missed note.
        let bad = json.replace(r#""missedNote":"Was on the phone""#, r#""missedNote":"""#);
        let err = decode_backup(&bad).unwrap_err();
        assert!(err.contains("marked Missed"), "{err}");
        assert!(err.contains("no Missed note"), "{err}");
        // Done slot may have an empty missed note, and vice versa: the sample proves it.
        assert!(decode_backup(&json).is_ok());
    }

    #[test]
    fn backup_allows_remembered_notes_on_empty_slots() {
        // Slot 53 of the sample is Empty with both notes remembered.
        let json = encode_backup(&sample_data(), "2026-12-28T12:00:00Z").unwrap();
        let backup = decode_backup(&json).unwrap();
        let s = backup.days["2026-12-28"].slots[&53].clone();
        assert_eq!(s.state, State::Empty);
        assert_eq!(s.done_note, "old done");
        assert_eq!(s.missed_note, "old missed");
    }

    #[test]
    fn backup_trims_outer_whitespace_and_drops_empty_slots() {
        let mut data = TrackerData::default();
        let mut day = DayData::default();
        day.slots.insert(2, slot(State::Done, "  read a book\n\n", "  "));
        day.slots.insert(3, Slot::default());
        data.days.insert("2026-12-28".into(), day);
        let json = encode_backup(&data, "2026-12-28T12:00:00Z").unwrap();
        assert!(!json.contains(r#""3""#), "empty slot must not be written: {json}");
        let backup = decode_backup(&json).unwrap();
        let s = &backup.days["2026-12-28"].slots[&2];
        assert_eq!(s.done_note, "read a book");
        assert_eq!(s.missed_note, "");
    }

    #[test]
    fn backup_rejects_oversized_notes_and_days() {
        let long = "x".repeat(MAX_NOTE_CHARS + 1);
        let mut data = TrackerData::default();
        let mut day = DayData::default();
        day.slots.insert(0, slot(State::Done, &long, ""));
        data.days.insert("2026-12-28".into(), day);
        let json = encode_backup(&data, "2026-12-28T12:00:00Z").unwrap();
        let err = decode_backup(&json).unwrap_err();
        assert!(err.contains("longer than 4000 characters"), "{err}");

        // Exactly at the limit is fine.
        let ok_note = "y".repeat(MAX_NOTE_CHARS);
        let mut data = TrackerData::default();
        let mut day = DayData::default();
        day.slots.insert(0, slot(State::Done, &ok_note, ""));
        data.days.insert("2026-12-28".into(), day);
        let json = encode_backup(&data, "2026-12-28T12:00:00Z").unwrap();
        assert!(decode_backup(&json).is_ok());

        // Too many days: build a minimal JSON directly so the test stays fast.
        // The count is checked before individual dates, so unique placeholder keys suffice.
        let mut days = String::from("{");
        for i in 0..(MAX_DAYS + 1) {
            if i > 0 {
                days.push(',');
            }
            days.push_str(&format!(r#""day-{i}":{{}}"#));
        }
        days.push('}');
        let json = format!(
            r#"{{"format":"trkr-backup","version":1,"appVersion":"1.0","exportedAt":"x","theme":"original","days":{days}}}"#
        );
        let err = decode_backup(&json).unwrap_err();
        assert!(err.contains("too many days"), "{err}");
    }

    #[test]
    fn backup_rejects_oversized_file() {
        let mut json = encode_backup(&TrackerData::default(), "x").unwrap();
        json.push_str(&" ".repeat(MAX_BACKUP_BYTES));
        let err = decode_backup(&json).unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    #[test]
    fn data_decode_normalizes_blank_colored_slots_but_keeps_other_note() {
        let json = r#"{
            "format":"trkr-data","version":1,"appVersion":"1.0","theme":"dark",
            "days":{"2026-12-28":{
                "0":{"state":"done","doneNote":"   ","missedNote":"phone"},
                "1":{"state":"missed","doneNote":"studied","missedNote":"\n\t "},
                "2":{"state":"done","doneNote":"ok","missedNote":"kept"},
                "3":{"state":"empty","doneNote":"remembered","missedNote":""}
            }}
        }"#;
        let data = decode_data(json).unwrap();
        assert_eq!(data.theme, Theme::Dark);
        let slots = &data.days["2026-12-28"].slots;
        // Slot 0: blank Done note cleared, Missed note untouched, state reverted.
        assert_eq!(slots[&0], slot(State::Empty, "", "phone"));
        // Slot 1: blank Missed note cleared, Done note untouched.
        assert_eq!(slots[&1], slot(State::Empty, "studied", ""));
        // Slot 2: valid Done, remembered Missed kept.
        assert_eq!(slots[&2], slot(State::Done, "ok", "kept"));
        // Slot 3: Empty with remembered note.
        assert_eq!(slots[&3], slot(State::Empty, "remembered", ""));
    }

    #[test]
    fn encode_sanitizes_blank_colored_slots() {
        let mut data = TrackerData::default();
        let mut day = DayData::default();
        day.slots.insert(0, slot(State::Done, "  ", "kept"));
        day.slots.insert(1, slot(State::Missed, "kept done", " "));
        data.days.insert("2026-12-28".into(), day);
        let json = encode_data(&data).unwrap();
        let back = decode_data(&json).unwrap();
        let slots = &back.days["2026-12-28"].slots;
        assert_eq!(slots[&0], slot(State::Empty, "", "kept"));
        assert_eq!(slots[&1], slot(State::Empty, "kept done", ""));
    }

    #[test]
    fn data_decode_rejects_structural_problems() {
        assert!(decode_data("").is_err());
        assert!(decode_data("{}").is_err());
        let wrong_format = r#"{"format":"trkr-backup","version":1,"appVersion":"1.0","theme":"original","days":{}}"#;
        assert!(decode_data(wrong_format).is_err());
        let wrong_version = r#"{"format":"trkr-data","version":9,"appVersion":"1.0","theme":"original","days":{}}"#;
        assert!(decode_data(wrong_version).is_err());
    }

    #[test]
    fn store_fresh_load_is_empty_without_warning() {
        let store = temp_store("fresh");
        let loaded = store.load();
        assert!(loaded.data.days.is_empty());
        assert_eq!(loaded.data.theme, Theme::Original);
        assert!(loaded.warning.is_none());
        let _ = fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn store_save_and_load_round_trip() {
        let store = temp_store("roundtrip");
        let data = sample_data();
        store.save(&data).unwrap();
        assert!(store.data_path().exists());
        assert!(!store.bak_path().exists());
        assert!(!store.tmp_path().exists());
        let loaded = store.load();
        assert_eq!(loaded.data, data);
        assert!(loaded.warning.is_none());

        // Second save creates the .bak with the previous good content.
        let mut data2 = data.clone();
        data2.theme = Theme::Dark;
        store.save(&data2).unwrap();
        assert!(store.bak_path().exists());
        let loaded = store.load();
        assert_eq!(loaded.data, data2);
        assert_eq!(decode_data(&fs::read_to_string(store.bak_path()).unwrap()).unwrap(), data);
        let _ = fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn store_recovers_from_backup_when_main_is_corrupt() {
        let store = temp_store("recover");
        let good = sample_data();
        store.save(&good).unwrap();
        // Make a second version so a .bak exists, then corrupt the main file.
        let mut newer = good.clone();
        newer.theme = Theme::Dark;
        store.save(&newer).unwrap();
        fs::write(store.data_path(), "{ definitely not json").unwrap();

        let loaded = store.load();
        assert_eq!(loaded.data, good, "should fall back to the previous good copy");
        assert!(loaded.warning.as_deref().unwrap().contains("previous saved copy"));
        // The main file is repaired and the warning is gone on the next load.
        let again = store.load();
        assert!(again.warning.is_none());
        assert_eq!(again.data, good);
        let _ = fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn store_quarantines_corrupt_main_when_no_usable_backup() {
        let store = temp_store("quarantine");
        fs::create_dir_all(&store.dir).unwrap();
        fs::write(store.data_path(), "garbage").unwrap();
        let loaded = store.load();
        assert!(loaded.data.days.is_empty());
        assert!(loaded.warning.as_deref().unwrap().contains("started fresh"));
        assert!(!store.data_path().exists());
        assert!(store.corrupt_path().exists());
        assert_eq!(fs::read_to_string(store.corrupt_path()).unwrap(), "garbage");
        // Saving afterwards must work and must not copy the corrupt file into .bak.
        let data = sample_data();
        store.save(&data).unwrap();
        assert_eq!(store.load().data, data);
        let _ = fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn store_handles_corrupt_main_and_corrupt_backup() {
        let store = temp_store("bothbad");
        fs::create_dir_all(&store.dir).unwrap();
        fs::write(store.data_path(), "garbage").unwrap();
        fs::write(store.bak_path(), "also garbage").unwrap();
        let loaded = store.load();
        assert!(loaded.data.days.is_empty());
        assert!(loaded.warning.is_some());
        assert!(store.corrupt_path().exists());
        let _ = fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn label_helpers_are_sane() {
        // Used in error messages; make sure they match the UI wording.
        assert_eq!(slot_range_label(0), "6:00–6:20 AM");
        let _ = SLOTS_PER_HOUR;
    }
}
