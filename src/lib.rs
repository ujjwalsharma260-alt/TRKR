//! TRKR Android app crate: Slint UI + trkr-core + a thin JNI bridge to the
//! hosting `MainActivity`.

slint::include_modules!();

pub mod view;

#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
mod bridge;

/// Entry point loaded by Android's `NativeActivity` (see `AndroidManifest.xml`).
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: slint::android::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("TRKR")
            .with_max_level(log::LevelFilter::Info),
    );

    // Grab the JavaVM/Activity handles before the backend takes ownership of app.
    if let Err(e) = bridge::init(&app) {
        log::error!("TRKR: couldn't initialize the Android bridge: {e}");
        return;
    }
    if let Err(e) = slint::android::init(app) {
        log::error!("TRKR: couldn't initialize the Slint Android backend: {e}");
        return;
    }
    if let Err(e) = app::run() {
        log::error!("TRKR: stopped with an error: {e}");
    }
}
