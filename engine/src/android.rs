//! JNI side of `io.github.medinstead.mothtune.Engine`.
use crate::{ctx::Emitter, Engine, DEVICE_NAME};
use jni::objects::{GlobalRef, JClass, JObject, JStaticMethodID, JString, JValue};
use jni::signature::{Primitive, ReturnType};
use jni::sys::jstring;
use jni::JNIEnv;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn text(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

/// Null on success, else what went wrong.
#[no_mangle]
pub extern "system" fn Java_io_github_medinstead_mothtune_Engine_nativeStart(mut env: JNIEnv, class: JClass, dir: JString, device: JString) -> jstring {
    if ENGINE.get().is_some() {
        return std::ptr::null_mut();
    }
    let dir = PathBuf::from(text(&mut env, &dir));
    let _ = DEVICE_NAME.set(text(&mut env, &device));
    let r = emitter(&mut env, &class).and_then(|emit| Engine::start(dir.join("library.db"), emit));
    match r {
        Ok(e) => {
            let _ = ENGINE.set(e);
            std::ptr::null_mut()
        }
        Err(e) => env.new_string(format!("{e:#}")).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut()),
    }
}

/// Passes events to the static method `onEvent(name, json)`. Class and method
/// are looked up here: engine threads could not find the app's classes.
fn emitter(env: &mut JNIEnv, class: &JClass) -> anyhow::Result<Emitter> {
    let vm = env.get_java_vm()?;
    let class_ref: GlobalRef = env.new_global_ref(class)?;
    let method: JStaticMethodID = env.get_static_method_id(class, "onEvent", "(Ljava/lang/String;Ljava/lang/String;)V")?;
    Ok(Arc::new(move |name: &str, data: Value| {
        let Ok(mut env) = vm.attach_current_thread_as_daemon() else { return };
        // a frame of its own: these threads never return to Java, so nothing else frees the strings
        let _ = env.with_local_frame(8, |env| -> jni::errors::Result<()> {
            let (n, d) = (JObject::from(env.new_string(name)?), JObject::from(env.new_string(data.to_string())?));
            let class: &JClass = class_ref.as_obj().into();
            // SAFETY: the id belongs to this class and the arguments fit its signature.
            unsafe {
                env.call_static_method_unchecked(class, method, ReturnType::Primitive(Primitive::Void), &[JValue::Object(&n).as_jni(), JValue::Object(&d).as_jni()])?;
            }
            Ok(())
        });
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
        }
    }))
}

/// `{"result": ...}` or `{"error": "..."}`. Blocks; not for the main thread.
#[no_mangle]
pub extern "system" fn Java_io_github_medinstead_mothtune_Engine_nativeCall(mut env: JNIEnv, _class: JClass, method: JString, params: JString) -> jstring {
    let (method, params) = (text(&mut env, &method), text(&mut env, &params));
    let r = match ENGINE.get() {
        None => Err("the engine is not running".into()),
        Some(e) => e.call(&method, serde_json::from_str(&params).unwrap_or(Value::Null)),
    };
    let out = match r {
        Ok(v) => json!({"result": v}),
        Err(e) => json!({"error": e}),
    };
    env.new_string(out.to_string()).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_io_github_medinstead_mothtune_Engine_nativeSave(_env: JNIEnv, _class: JClass) {
    if let Some(e) = ENGINE.get() {
        e.save();
    }
}
