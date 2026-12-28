//! Conversion between `trkr-core` view data and the Slint models/palette.

use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use trkr_core::{
    hour_range, hour_title, PickerState, Session, Theme, HOUR_COUNT, SLOT_COUNT,
};

use crate::{MainWindow, Pal, PickerCellView, RowView, SlotView};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

struct Palette {
    bg: Color,
    panel: Color,
    panel_line: Color,
    row: Color,
    row_line: Color,
    r#box: Color,
    box_line: Color,
    ink: Color,
    muted: Color,
    accent: Color,
    on_accent: Color,
    pill: Color,
    pill_line: Color,
    field: Color,
    field_line: Color,
    done_ink: Color,
    missed_ink: Color,
    done_tint: Color,
    missed_tint: Color,
    accent_soft: Color,
    scrim: Color,
    shadow: Color,
}

/// Builds a color from `0xAARRGGBB`.
const fn argb(v: u32) -> Color {
    Color::from_argb_encoded(v)
}

// Done and Missed are fixed in every theme.
const DONE: Color = argb(0xFF1B8449);
const MISSED: Color = argb(0xFFCC3D41);
const ON_STATE: Color = argb(0xFFFFFFFF);

fn palette_for(theme: Theme) -> Palette {
    match theme {
        Theme::Original => Palette {
            bg: argb(0xFFD9E7F8),
            panel: argb(0xFFFCF7EA),
            panel_line: argb(0xFFE9E0CC),
            row: argb(0xFFF7F0E1),
            row_line: argb(0xFFEADFCB),
            r#box: argb(0xFFFFFFFF),
            box_line: argb(0xFFBFCEDF),
            ink: argb(0xFF1E2A44),
            muted: argb(0xFF4E5E79),
            accent: argb(0xFF2C5BC0),
            on_accent: argb(0xFFFFFFFF),
            pill: argb(0xFFFFFFFF),
            pill_line: argb(0xFFC9D6E8),
            field: argb(0xFFFFFFFF),
            field_line: argb(0xFFDCD2BE),
            done_ink: argb(0xFF155C35),
            missed_ink: argb(0xFF96242A),
            done_tint: argb(0xFFDAE6D2),
            missed_tint: argb(0xFFF5DBD1),
            accent_soft: argb(0xFFE7E7E6),
            scrim: argb(0x780C162A),
            shadow: argb(0x33000000),
        },
        Theme::Paper => Palette {
            bg: argb(0xFFE9E1D2),
            panel: argb(0xFFFAF6EC),
            panel_line: argb(0xFFE8DFCF),
            row: argb(0xFFF4EEE1),
            row_line: argb(0xFFE6DCC9),
            r#box: argb(0xFFFFFDF8),
            box_line: argb(0xFFD6C9B2),
            ink: argb(0xFF33291F),
            muted: argb(0xFF685A47),
            accent: argb(0xFF8C4F1E),
            on_accent: argb(0xFFFFFFFF),
            pill: argb(0xFFFFFDF8),
            pill_line: argb(0xFFD6C9B2),
            field: argb(0xFFFFFDF8),
            field_line: argb(0xFFDDD1BC),
            done_ink: argb(0xFF17572F),
            missed_ink: argb(0xFF8C2024),
            done_tint: argb(0xFFD9E5D4),
            missed_tint: argb(0xFFF3DAD2),
            accent_soft: argb(0xFFEFE5D7),
            scrim: argb(0x7D1E140C),
            shadow: argb(0x33000000),
        },
        Theme::Dark => Palette {
            bg: argb(0xFF0F1622),
            panel: argb(0xFF1A2434),
            panel_line: argb(0xFF263349),
            row: argb(0xFF1F2B3D),
            row_line: argb(0xFF2E3D55),
            r#box: argb(0xFF243248),
            box_line: argb(0xFF364863),
            ink: argb(0xFFEAF0F8),
            muted: argb(0xFF9AABC2),
            accent: argb(0xFF8CB8FF),
            on_accent: argb(0xFF0E1A30),
            pill: argb(0xFF243248),
            pill_line: argb(0xFF364863),
            field: argb(0xFF121B29),
            field_line: argb(0xFF364863),
            done_ink: argb(0xFF8CDCA9),
            missed_ink: argb(0xFFFFB0B2),
            done_tint: argb(0xFF1A3939),
            missed_tint: argb(0xFF412A37),
            accent_soft: argb(0xFF2A3950),
            scrim: argb(0x96000000),
            shadow: argb(0x66000000),
        },
    }
}

pub fn apply_palette(ui: &MainWindow, theme: Theme) {
    let p = palette_for(theme);
    let pal = ui.global::<Pal>();
    pal.set_bg(p.bg);
    pal.set_panel(p.panel);
    pal.set_panel_line(p.panel_line);
    pal.set_row(p.row);
    pal.set_row_line(p.row_line);
    pal.set_box(p.r#box);
    pal.set_box_line(p.box_line);
    pal.set_ink(p.ink);
    pal.set_muted(p.muted);
    pal.set_accent(p.accent);
    pal.set_on_accent(p.on_accent);
    pal.set_pill(p.pill);
    pal.set_pill_line(p.pill_line);
    pal.set_field(p.field);
    pal.set_field_line(p.field_line);
    pal.set_done(DONE);
    pal.set_missed(MISSED);
    pal.set_on_state(ON_STATE);
    pal.set_done_ink(p.done_ink);
    pal.set_missed_ink(p.missed_ink);
    pal.set_done_tint(p.done_tint);
    pal.set_missed_tint(p.missed_tint);
    pal.set_accent_soft(p.accent_soft);
    pal.set_scrim(p.scrim);
    pal.set_toast_bg(p.ink);
    pal.set_toast_text(p.bg);
    pal.set_shadow(p.shadow);
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

pub fn slot_model(session: &Session) -> ModelRc<SlotView> {
    let mut slots: Vec<SlotView> = Vec::with_capacity(SLOT_COUNT);
    for v in session.slot_views() {
        slots.push(SlotView {
            state: v.state.as_int(),
            preview: SharedString::from(v.preview),
            editing: v.editing,
            is_now: v.is_now,
        });
    }
    ModelRc::new(VecModel::from(slots))
}

pub fn row_model(session: &Session) -> ModelRc<RowView> {
    let views = session.slot_views();
    let mut rows: Vec<RowView> = Vec::with_capacity(HOUR_COUNT);
    for r in 0..HOUR_COUNT {
        let title = hour_title(r); // e.g. "6 AM", "12 PM"
        let (hour, ampm) = title.split_once(' ').unwrap_or((title.as_str(), ""));
        let is_now = (0..3).any(|c| views[r * 3 + c].is_now);
        rows.push(RowView {
            hour: SharedString::from(hour),
            ampm: SharedString::from(ampm),
            range: SharedString::from(hour_range(r)),
            is_now,
        });
    }
    ModelRc::new(VecModel::from(rows))
}

pub fn picker_model(picker: &PickerState) -> ModelRc<PickerCellView> {
    let cells: Vec<PickerCellView> = picker
        .cells
        .iter()
        .map(|c| PickerCellView {
            label: SharedString::from(c.label.as_str()),
            iso: SharedString::from(c.iso.as_str()),
            disabled: c.disabled,
            selected: c.selected,
            is_today: c.is_today,
            has_data: c.has_data,
        })
        .collect();
    ModelRc::new(VecModel::from(cells))
}
