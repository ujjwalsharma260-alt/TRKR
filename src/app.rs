//! Application controller: owns `Session` + `Store`, keeps the Slint UI in
//! sync, and mediates backup/restore with `MainActivity`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Timer, TimerMode};
use trkr_core::date::parse_now_info;
use trkr_core::slot_row;
use trkr_core::storage::decode_backup;
use trkr_core::{Backup, BackupSummary, Session, State, Store, SLOT_COUNT};

use crate::bridge;
use crate::view;
use crate::MainWindow;

struct AppState {
    store: Store,
    session: Session,
    /// Validated backup waiting for the user's confirmation.
    pending_restore: Option<Backup>,
    /// A system file picker / read / write is in flight.
    io_busy: bool,
    /// Last `YYYY-MM-DDTHH:MM` seen from the system clock.
    last_now: String,
}

/// Entry point called from `android_main` after the Slint backend is ready.
pub fn run() -> Result<(), String> {
    let dir = bridge::files_dir()?;
    let store = Store::new(dir);
    let loaded = store.load();
    let now_info = bridge::now_info()?;
    let (today, minutes) = parse_now_info(&now_info)
        .ok_or_else(|| format!("Unexpected clock value from Android: {now_info}"))?;
    let session = Session::new(loaded.data, today, minutes);

    let ui = MainWindow::new().map_err(|e| format!("Couldn't create the window: {e}"))?;
    let state = Rc::new(RefCell::new(AppState {
        store,
        session,
        pending_restore: None,
        io_busy: false,
        last_now: now_info,
    }));

    push(&ui, &state.borrow());
    wire(&ui, &state);
    start_timers(&ui, &state);

    if let Some(warning) = loaded.warning {
        show_toast(&ui, warning);
    }

    let result = ui.run().map_err(|e| format!("UI error: {e}"));

    // Best-effort final save when the window closes.
    {
        let st = state.borrow();
        if st.session.is_dirty() {
            let _ = st.store.save(st.session.data());
        }
    }
    result
}

// ---------------------------------------------------------------------------
// Pushing state to the UI
// ---------------------------------------------------------------------------

fn push(ui: &MainWindow, st: &AppState) {
    let s = &st.session;

    view::apply_palette(ui, s.theme());
    ui.set_slots(view::slot_model(s));
    ui.set_rows(view::row_model(s));

    ui.set_date_title(s.view_date().title().into());
    ui.set_date_sub(format!("{} · Tap for calendar", s.relative_day_label()).into());
    ui.set_can_prev(s.can_go_prev());
    ui.set_can_next(s.can_go_next());
    ui.set_can_today(s.can_go_today());

    // Inline editor.
    match s.editor() {
        Some(ed) => {
            let row = slot_row(ed.slot as usize) as i32;
            let kind = ed.kind.as_int();
            let label = s.editor_title();
            // While the user is typing into the same editor, its text is owned by
            // the TextInput (mirrored into the Session on every keystroke). Do not
            // write it back here or the cursor would jump while a background
            // refresh (clock tick) happens.
            let same_editor = ui.get_editor_open()
                && ui.get_editor_row() == row
                && ui.get_editor_kind() == kind
                && ui.get_editor_label().as_str() == label;
            ui.set_editor_open(true);
            ui.set_editor_row(row);
            ui.set_editor_kind(kind);
            ui.set_editor_label(label.into());
            ui.set_editor_hint(s.editor_hint().into());
            if !same_editor {
                ui.set_editor_text(s.editor_text().into());
            }
        }
        None => {
            ui.set_editor_open(false);
            ui.set_editor_row(-1);
            ui.set_editor_kind(0);
            ui.set_editor_label("".into());
            ui.set_editor_hint("".into());
            ui.set_editor_text("".into());
        }
    }

    // Date picker.
    match s.picker_state() {
        Some(p) => {
            ui.set_picker_title(p.title.clone().into());
            ui.set_picker_prev_enabled(p.can_prev);
            ui.set_picker_next_enabled(p.can_next);
            ui.set_picker_cells(view::picker_model(&p));
            ui.set_picker_open(true);
        }
        None => {
            ui.set_picker_open(false);
        }
    }

    // Restore confirmation.
    match &st.pending_restore {
        Some(backup) => {
            ui.set_confirm_text(confirm_text(backup.summary(), backup.theme.label()).into());
            ui.set_confirm_open(true);
        }
        None => {
            ui.set_confirm_open(false);
            ui.set_confirm_text("".into());
        }
    }

    ui.set_io_busy(st.io_busy);
}

fn confirm_text(summary: BackupSummary, theme: &str) -> String {
    let counts = match (summary.days, summary.tracked_slots) {
        (0, _) => "This backup is valid but contains no tracked slots.".to_string(),
        (1, 1) => "This backup contains 1 day with 1 tracked slot.".to_string(),
        (1, n) => format!("This backup contains 1 day with {n} tracked slots."),
        (d, 1) => format!("This backup contains {d} days with 1 tracked slot."),
        (d, n) => format!("This backup contains {d} days with {n} tracked slots."),
    };
    format!(
        "{counts} It was made with the {theme} theme.\n\nRestoring replaces every current day, note and setting on this phone. This can't be undone."
    )
}

fn show_toast(ui: &MainWindow, text: impl Into<slint::SharedString>) {
    ui.set_toast_shown(false);
    ui.set_toast_text(text.into());
    ui.set_toast_shown(true);
}

/// Writes the data file when there are unsaved changes.
fn save_now(ui: &MainWindow, st: &mut AppState) {
    if !st.session.is_dirty() {
        return;
    }
    match st.store.save(st.session.data()) {
        Ok(()) => st.session.mark_saved(),
        Err(e) => show_toast(ui, format!("Couldn't save: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Callbacks
// ---------------------------------------------------------------------------

fn wire(ui: &MainWindow, state: &Rc<RefCell<AppState>>) {
    let weak = ui.as_weak();

    // --- Slot boxes and notes ------------------------------------------------
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_slot_clicked(move |index| {
            let Some(ui) = weak.upgrade() else { return };
            if index < 0 || index as usize >= SLOT_COUNT {
                return;
            }
            let mut st = state.borrow_mut();
            st.session.tap_slot(index as u8);
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        ui.on_note_edited(move |text| {
            // Only update the Session. A repeating save timer persists the change
            // shortly after typing pauses; the UI keeps ownership of the text.
            state.borrow_mut().session.note_edited(text.as_str());
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_editor_kind_picked(move |kind| {
            let Some(ui) = weak.upgrade() else { return };
            let state_kind = match kind {
                1 => State::Done,
                2 => State::Missed,
                _ => return,
            };
            let mut st = state.borrow_mut();
            st.session.set_editor_kind(state_kind);
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_editor_cleared(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.clear_editor();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_editor_done(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.close_editor();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_background_tapped(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            if !st.session.is_editing() {
                return;
            }
            st.session.close_editor();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }

    // --- Date navigation ------------------------------------------------------
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_prev_day(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.prev_day();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_next_day(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.next_day();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_today_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.go_today();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }

    // --- Date picker ----------------------------------------------------------
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_open_picker(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.open_picker();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_picker_closed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.close_picker();
            push(&ui, &st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_picker_prev(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.picker_prev_month();
            push(&ui, &st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_picker_next(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.picker_next_month();
            push(&ui, &st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_picker_today(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            st.session.go_today();
            push(&ui, &st);
            save_now(&ui, &mut st);
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_day_picked(move |iso| {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            let picked = st.session.picker_pick(iso.as_str());
            push(&ui, &st);
            if picked {
                save_now(&ui, &mut st);
            }
        });
    }

    // --- Theme ------------------------------------------------------------------
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_theme_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            let theme = st.session.cycle_theme();
            push(&ui, &st);
            save_now(&ui, &mut st);
            show_toast(&ui, format!("Theme: {}", theme.label()));
        });
    }

    // --- Backup -----------------------------------------------------------------
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_backup_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            if st.io_busy {
                return;
            }
            let stamp = match bridge::now_stamp() {
                Ok(s) => s,
                Err(e) => {
                    show_toast(&ui, format!("Backup failed: {e}"));
                    return;
                }
            };
            // Commits any open editor first (blank-note rule applies).
            let json = match st.session.export_backup(&stamp) {
                Ok(j) => j,
                Err(e) => {
                    push(&ui, &st);
                    show_toast(&ui, format!("Backup failed: {e}"));
                    return;
                }
            };
            save_now(&ui, &mut st);
            let name = format!("trkr-backup-{}.json", st.session.today().to_iso());
            match bridge::start_backup(&json, &name) {
                Ok(()) => {
                    st.io_busy = true;
                    push(&ui, &st);
                }
                Err(e) => {
                    push(&ui, &st);
                    show_toast(&ui, format!("Backup failed: {e}"));
                }
            }
        });
    }

    // --- Restore ------------------------------------------------------------------
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_restore_clicked(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            if st.io_busy {
                return;
            }
            match bridge::start_restore() {
                Ok(()) => {
                    st.io_busy = true;
                    push(&ui, &st);
                }
                Err(e) => {
                    show_toast(&ui, format!("Restore failed: {e}"));
                }
            }
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_restore_cancel(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            if st.pending_restore.take().is_some() {
                push(&ui, &st);
            }
        });
    }
    {
        let state = state.clone();
        let weak = weak.clone();
        ui.on_restore_confirm(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            let Some(backup) = st.pending_restore.take() else {
                return;
            };
            st.session.apply_restore(backup);
            push(&ui, &st);
            save_now(&ui, &mut st);
            show_toast(&ui, "Backup restored");
        });
    }

    // `toast-dismissed` needs no handler: the UI has already hidden the toast.
}

// ---------------------------------------------------------------------------
// Timers: autosave, clock, and backup/restore results
// ---------------------------------------------------------------------------

fn start_timers(ui: &MainWindow, state: &Rc<RefCell<AppState>>) {
    let weak = ui.as_weak();

    // Autosave: persists changes shortly after typing pauses and after actions.
    {
        let weak = weak.clone();
        let state = state.clone();
        let save_timer = Timer::default();
        save_timer.start(TimerMode::Repeated, Duration::from_millis(800), move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut st = state.borrow_mut();
            save_now(&ui, &mut st);
        });
        // Leak the timer handle into a static-like owner for the app's lifetime:
        // Slint timers stop when dropped, and `ui.run()` blocks until exit.
        std::mem::forget(save_timer);
    }

    // Clock: keeps "today", the current Slot marker and rollover rules fresh.
    {
        let weak = weak.clone();
        let state = state.clone();
        let clock_timer = Timer::default();
        clock_timer.start(TimerMode::Repeated, Duration::from_millis(5000), move || {
            let Some(ui) = weak.upgrade() else { return };
            let now_info = match bridge::now_info() {
                Ok(n) => n,
                Err(e) => {
                    log::warn!("TRKR: clock read failed: {e}");
                    return;
                }
            };
            let mut st = state.borrow_mut();
            if st.last_now == now_info {
                return;
            }
            st.last_now = now_info.clone();
            let changed = st.session.clock_tick(&now_info);
            if changed {
                push(&ui, &st);
                save_now(&ui, &mut st);
            }
        });
        std::mem::forget(clock_timer);
    }

    // Backup / restore results come back from Java threads asynchronously.
    {
        let weak = weak.clone();
        let state = state.clone();
        let poll_timer = Timer::default();
        poll_timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let Some(ui) = weak.upgrade() else { return };
            if !state.borrow().io_busy {
                return;
            }
            poll_io(&ui, &state);
        });
        std::mem::forget(poll_timer);
    }
}

fn poll_io(ui: &MainWindow, state: &Rc<RefCell<AppState>>) {
    let backup_result = match bridge::take_backup_result() {
        Ok(r) => r,
        Err(e) => {
            let mut st = state.borrow_mut();
            st.io_busy = false;
            push(ui, &st);
            show_toast(ui, format!("Backup failed: {e}"));
            return;
        }
    };
    let restore_result = match bridge::take_restore_result() {
        Ok(r) => r,
        Err(e) => {
            let mut st = state.borrow_mut();
            st.io_busy = false;
            push(ui, &st);
            show_toast(ui, format!("Restore failed: {e}"));
            return;
        }
    };

    if backup_result.is_none() && restore_result.is_none() {
        return;
    }

    let mut st = state.borrow_mut();

    if let Some(raw) = backup_result {
        st.io_busy = false;
        let (kind, message) = split_result(&raw);
        match kind {
            "ok" => show_toast(ui, "Backup saved"),
            "cancelled" => show_toast(ui, "Backup cancelled"),
            _ => {
                let detail = if message.is_empty() {
                    "unknown error"
                } else {
                    message
                };
                show_toast(ui, format!("Backup failed: {detail}"));
            }
        }
        push(ui, &st);
    }

    if let Some(raw) = restore_result {
        st.io_busy = false;
        let (kind, message) = split_result(&raw);
        match kind {
            "ok" => match decode_backup(message) {
                Ok(backup) => {
                    // Validated: remember it, but change nothing until confirmed.
                    st.pending_restore = Some(backup);
                }
                Err(e) => show_toast(ui, format!("Can't restore: {e}")),
            },
            "cancelled" => { /* user backed out: nothing changes */ }
            _ => {
                let detail = if message.is_empty() {
                    "unknown error"
                } else {
                    message
                };
                show_toast(ui, format!("Restore failed: {detail}"));
            }
        }
        push(ui, &st);
    }
}

fn split_result(raw: &str) -> (&str, &str) {
    match raw.find('\n') {
        Some(i) => (&raw[..i], &raw[i + 1..]),
        None => (raw, ""),
    }
}
