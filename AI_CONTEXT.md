# AI Context — TRKR app

This file is the **session context** for any AI agent working on the TRKR repo.
Read it first. It summarizes what TRKR is, how it's built, how to release the
APK through GitHub CI without installing anything locally, and how the codebase
is organized.

## 1. Project overview (in one paragraph)

TRKR is a private, offline 20-minute day tracker for Android. Each calendar date
records what the user did or did not do in every twenty-minute slot of a fixed
evening-to-midnight schedule (6 AM → midnight, 18 hour rows × 3 slots). It's
written in **Rust** with a **Slint** UI, a pure-Rust `trkr-core` domain crate,
and a thin **JNI bridge** to a `NativeActivity` Android host. Backups/restore go
through the system document picker; there is no network.

## 2. How to build the APK through GitHub (no local install)

**Do NOT install Rust, cargo, the Android SDK, NDK, or Android Studio locally.**
The local machine has none of these, so local builds/tests fail. CI is the build
runner.

### The CI pipeline (`.github/workflows/build.yml`)

Triggered on every `push` to `main` and on `workflow_dispatch`. It runs on
`ubuntu-latest` (which preinstalls JDK 17, the Android SDK with platform 36,
build-tools 36.0.0, plus Rust/Cargo):

1. `actions/checkout@v7` — clones the repo.
2. `actions/setup-java@v6` — Temurin JDK 17.
3. `actions-rust-lang/setup-rust-toolchain@v1` — stable Rust + the
   `aarch64-linux-android` target (`rustflags: ""`, warnings are not errors).
4. `gradle/actions/setup-gradle@v6` — Gradle **8.13** (AGP 8.13 requires it).
5. `cargo test -p trkr-core --release` — runs `trkr-core` unit tests on the host
   (no Android needed; `trkr-core` has no platform deps).
6. **Install Android NDK r30 (`30.0.16248370`)** and configure it as the NDK
   toolchain (`aarch64-linux-android26-clang`, minSdk 26), setting
   `ANDROID_NDK`, `ANDROID_NDK_HOME`, `ANDROID_NDK_ROOT`.
   **Why r30 and not the runner's preinstalled NDK 27:** Slint's Android
   renderer uses Skia (`skia-safe`/`skia-bindings`), whose prebuilt Android
   libraries reference `std::__ndk1::__hash_memory`. That symbol exists in
   NDK r30's libc++ (both `libc++_static.a` and `libc++_shared.so`) but not in
   NDK r27's. Building with r27 leaves an unresolved symbol in `libtrkr.so`,
   and the app crashes at launch with
   `UnsatisfiedLinkError: cannot locate symbol "_ZNSt6__ndk113__hash_memoryEPKvm"`.
   With r30, Skia's `c++_static` + `c++abi` are linked statically into
   `libtrkr.so`; no `libc++_shared.so` is needed or packaged (the workflow
   removes any stale copy). `AndroidManifest.xml` keeps
   `android:extractNativeLibs="true"`.
   Then `cargo build --release --package trkr --target aarch64-linux-android`
   produces `target/aarch64-linux-android/release/libtrkr.so`, which is copied
   to `android/app/src/main/jniLibs/arm64-v8a/libtrkr.so`.
7. `gradle assembleDebug --no-daemon` (inside `android/`) — builds the
   **debug APK**.
8. `actions/upload-artifact@v7` — uploads `trkr-apk` from
   `android/app/build/outputs/apk/debug/*.apk`.

### How to get the APK

1. Commit and push your changes to `main` (or trigger **Actions → Build APK →
   Run workflow** with `workflow_dispatch`).
2. Go to the GitHub repo → **Actions** → **Build APK** → latest run.
3. Scroll to the **Artifacts** section at the bottom of the run summary and
   download **trkr-apk** (a zip containing `app-debug.apk`).
4. Extract the zip, copy `app-debug.apk` to the phone, and install it (allow
   "install unknown apps" for your file manager/browser).
5. On failure, open the failed step's log and check the `::error` annotations.

## 3. Architecture & module map

All source lives under `C:\Users\HP\Desktop\TRKR` (repo root).

### Top-level (Rust workspace)

| File | Role |
|------|------|
| `Cargo.toml` | Workspace root + `trkr` app crate (`cdylib`); Slint + jni deps; build.rs compiles `ui/app.slint` |
| `build.rs` | `slint_build::compile("ui/app.slint")` — generates Rust bindings from Slint UI |
| `Cargo.lock` | Locked dependency versions (commit this) |
| `src/lib.rs` | App crate entry: `android_main` on Android; wires `slint::android::init`, `bridge::init`, `app::run` |
| `src/app.rs` | `AppState` + `run()`: owns `Store`/`Session`, pushes state to UI, wires all callbacks (slots, notes, nav, picker, theme, backup/restore), timers (autosave 800ms, clock 5s, IO poll 250ms) |
| `src/bridge.rs` | JNI bridge to `com.trkr.app.MainActivity`: `files_dir`, `now_info`, `now_stamp`, `start_backup`, `take_backup_result`, `start_restore`, `take_restore_result` |
| `src/view.rs` | Converts `trkr-core` view data → Slint models/palette; builds `slot_model`, `row_model`, `picker_model`, `apply_palette` |
| `ui/app.slint` | Slint UI source: `MainWindow` component, compact full-day grid (`SlotBox`, all 18 Hour rows fit on one screen without scrolling), note editor overlay sheet, `DayCell`, `ActionPill`, `ThemeButton`, `NavButton`, date picker overlay, restore dialog, toast |

### Core domain crate (`core/`)

| File | Role |
|------|------|
| `core/Cargo.toml` | `trkr-core` package; deps: `serde`, `serde_json` only (no UI/platform) |
| `core/Cargo.lock` | locked deps for core |
| `core/src/lib.rs` | module declarations + public re-exports |
| `core/src/date.rs` | `Date` type (`YYYY-MM-DD`), now-info parsing |
| `core/src/model.rs` | `Theme`, `SlotViewData`, `Backup`, `BackupSummary`, `Loaded`, `Store`-related types, `SLOT_COUNT`, `HOUR_COUNT` |
| `core/src/session.rs` | `Session`: tap slot/preview, note editing, day navigation, clock tick, export/import backup, editor/picker state |
| `core/src/storage.rs` | `Store`: file-based load/save, `decode_backup`, `APP_VERSION` |

### Android host (`android/`)

| File | Role |
|------|------|
| `android/build.gradle.kts` | root: AGP 8.13.0 plugin |
| `android/settings.gradle.kts` | `:app` module |
| `android/gradle.properties` | `-Xmx2048m`, AndroidX |
| `android/app/build.gradle.kts` | app: compileSdk 36, minSdk 26, targetSdk 36, `abiFilters=["arm64-v8a"]`, `jniLibs.srcDirs`, core-ktx dep |
| `android/app/src/main/AndroidManifest.xml` | `NativeActivity`, `android.app.lib_name = "trkr"`, launcher intent |
| `android/app/src/main/java/com/trkr/app/MainActivity.java` | JNI methods: `trkrFilesDir`, `trkrNowInfo`, `trkrNowStamp`, `trkrBackup`, `takeBackupResult`, `trkrRestore`, `takeRestoreResult`; file picker + backup write/restore read (16 MB cap) |
| `android/app/src/main/jniLibs/arm64-v8a/libtrkr.so` | prebuilt Rust shared library (do not hand-edit; regenerated by CI build) |
| `android/app/src/main/res/` | icons, colors, styles |

### Domain vocabulary (`GLOSSARY.md`)

Keep `GLOSSARY.md` in sync if you change the model. Canonical terms: Day, Hour
row, Slot, Slot state (Empty/Done/Missed), Note (Done note / Missed note).
Avoid: Log/page/entry, Time block/hour slot, Box/cell/interval, Status/mark/color,
Comment/memo/hour note/description, Green note/activity note, Red note/excuse/reason.

## 4. Key behaviors implemented

- **Day tracking**: 18 hour rows × 3 twenty-minute slots per day, all visible at once in a fixed full-day grid (no scrolling, no per-row preview strips).
- **Slot states**: Empty (untracked, no note), Done (green, requires Done note), Missed (red, requires Missed note). Tapping a Slot opens the note editor overlay immediately: an Empty Slot opens as a new Done Slot, and a colored Slot opens with its current state and Note. Inside the editor, explicit Done / Missed buttons switch state, Done saves/closes, and Clear removes the Slot state and both remembered notes. Earlier Slots on today (and past Days) remain editable later in the day.
- **Note editor**: overlay sheet; autosaves after typing pauses (800ms); a blank note saved or dismissed reverts that Slot to Empty.
- **Date navigation**: prev/next/today; calendar picker overlay to jump to any date.
- **Themes**: Original / Paper / Dark; cycled via theme button; palette applied from Rust.
- **Backup/restore**: JSON backup to system save-as sheet; restore from document picker; 16 MB size cap; confirm-before-replace dialog.
- **Clock tick**: 5s timer keeps "today", current-slot marker, and rollover fresh; persists on date change.
- **NativeActivity**: Slint paints fullscreen behind translucent status/nav bars.

## 5. Constraints to remember

- **No Rust toolchain locally** → `cargo build/test` fail locally; CI runs `cargo test`.
- **No Android SDK/NDK locally** → `gradle` fails locally; CI builds the APK.
- **arm64-v8a only** — `ndk.abiFilters.add("arm64-v8a")`; the Rust `cdylib` compiles to `libtrkr.so` for that ABI.
- **Rust edition 2021**, crate-type `cdylib` for the app crate (Android shared lib).
- **Slint 1.19.1** — Android feature `backend-android-activity-06`; host builds use `renderer-software`.
- Tests: `trkr-core` unit tests via `cargo test --release` in CI (host, no Android).

## 6. Git workflow

1. Stage intentional changes (exclude `target/`, `android/build/`, `android/app/build/`, `jniLibs/`, `.gradle/`).
2. `git commit -F <message-file>`.
3. `git push` to trigger CI → builds APK + runs core tests → artifacts in Actions.

Never commit `target/`, `android/app/build/`, `jniLibs/`, or `local.properties`.
