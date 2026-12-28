//! Thin JNI bridge to the hosting `com.trkr.app.MainActivity`.
//!
//! All Java methods are called on the Activity object itself (resolved by
//! signature) instead of looking up the class, which avoids class-loader
//! surprises from threads attached to the JVM.

use std::sync::OnceLock;

use jni::objects::{GlobalRef, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};
use slint::android::AndroidApp;

struct AndroidCtx {
    vm: JavaVM,
    activity: GlobalRef,
}

// Safety: JavaVM and GlobalRef are designed to be shared across threads. Every
// use attaches the calling thread first (see `with_activity`).
unsafe impl Send for AndroidCtx {}
unsafe impl Sync for AndroidCtx {}

static CTX: OnceLock<AndroidCtx> = OnceLock::new();

/// Must be called once from `android_main` before any bridge function.
pub fn init(app: &AndroidApp) -> Result<(), String> {
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) }
        .map_err(|e| format!("JavaVM: {e}"))?;
    let activity_obj = unsafe { JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
    let env = vm
        .attach_current_thread()
        .map_err(|e| format!("attach: {e}"))?;
    let activity = env
        .new_global_ref(&activity_obj)
        .map_err(|e| format!("activity reference: {e}"))?;
    drop(env);
    CTX.set(AndroidCtx { vm, activity })
        .map_err(|_| "bridge already initialized".to_string())
}

/// Runs `f` with a JNI env attached to this thread, inside a local reference
/// frame. A pending Java exception is logged and cleared so later calls work.
fn with_activity<T>(
    f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>,
) -> Result<T, String> {
    let ctx = CTX
        .get()
        .ok_or_else(|| "bridge not initialized".to_string())?;
    let mut env = ctx
        .vm
        .attach_current_thread()
        .map_err(|e| format!("attach: {e}"))?;
    let result = env.with_local_frame(16, |env| f(env, ctx.activity.as_obj()));
    if result.is_err() {
        if let Ok(true) = env.exception_check() {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
        }
    }
    result.map_err(|e| format!("JNI: {e}"))
}

fn call_string(env: &mut JNIEnv, activity: &JObject, name: &str) -> jni::errors::Result<String> {
    let value = env.call_method(activity, name, "()Ljava/lang/String;", &[])?;
    let obj = value.l()?;
    let text = JString::from(obj);
    let s: String = env.get_string(&text)?.into();
    Ok(s)
}

fn take_string(
    env: &mut JNIEnv,
    activity: &JObject,
    name: &str,
) -> jni::errors::Result<Option<String>> {
    let value = env.call_method(activity, name, "()Ljava/lang/String;", &[])?;
    let obj = value.l()?;
    if obj.is_null() {
        return Ok(None);
    }
    let text = JString::from(obj);
    let s: String = env.get_string(&text)?.into();
    Ok(Some(s))
}

/// Absolute path of the app's private files directory.
pub fn files_dir() -> Result<String, String> {
    with_activity(|env, activity| call_string(env, activity, "trkrFilesDir"))
}

/// Local date and time as `YYYY-MM-DDTHH:MM`.
pub fn now_info() -> Result<String, String> {
    with_activity(|env, activity| call_string(env, activity, "trkrNowInfo"))
}

/// Current time as an ISO-8601 timestamp with offset (for backups).
pub fn now_stamp() -> Result<String, String> {
    with_activity(|env, activity| call_string(env, activity, "trkrNowStamp"))
}

/// Opens the system "save as" sheet for a backup.
pub fn start_backup(json: &str, suggested_name: &str) -> Result<(), String> {
    with_activity(|env, activity| {
        let jjson = env.new_string(json)?;
        let jname = env.new_string(suggested_name)?;
        env.call_method(
            activity,
            "trkrBackup",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[JValue::Object(&jjson), JValue::Object(&jname)],
        )?;
        Ok(())
    })
}

/// Returns `None` while the save is still in progress.
pub fn take_backup_result() -> Result<Option<String>, String> {
    with_activity(|env, activity| take_string(env, activity, "takeBackupResult"))
}

/// Opens the system document picker for a backup file.
pub fn start_restore() -> Result<(), String> {
    with_activity(|env, activity| {
        env.call_method(activity, "trkrRestore", "()V", &[])?;
        Ok(())
    })
}

/// Returns `None` while the picker/read is still in progress.
pub fn take_restore_result() -> Result<Option<String>, String> {
    with_activity(|env, activity| take_string(env, activity, "takeRestoreResult"))
}
