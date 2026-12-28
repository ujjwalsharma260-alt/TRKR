//! TRKR core: pure-Rust domain logic, persistence formats and file store.
//!
//! This crate has no UI or platform dependencies, so it can be unit-tested on
//! any host and reused unchanged by the Android app crate.

pub mod date;
pub mod model;
pub mod session;
pub mod storage;

pub use date::Date;
pub use model::*;
pub use session::{PickerCell, PickerState, Session, SlotViewData};
pub use storage::{Backup, BackupSummary, Loaded, Store, APP_VERSION};
