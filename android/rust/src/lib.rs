//! JNI bridge for the Android keyboard: one VIMEK engine per keyboard session, Telex or VNI,
//! with typo repair tuned for touch screens (a key replaced by the one beside it on its row).
//!
//! Each call returns what the keyboard must do, encoded as `"<backspaces>,<pass>,<text>"`:
//! delete `backspaces` characters before the cursor, insert `text`, then type the key itself if
//! `pass` is 1.

use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use std::sync::Arc;
use vimek_core::{install_syllable_counts, Engine, InputMethod, Key, Options, Output, SyllableCounts};

fn options(method: jint) -> Options {
    Options {
        method: if method == 1 { InputMethod::Vni } else { InputMethod::Telex },
        typo_repair: true,
        typo_touch: true,
        ..Options::default()
    }
}

/// `"<backspaces>,<pass>,<text>"`.
pub fn encode(out: &Output) -> String {
    format!("{},{},{}", out.backspaces, u8::from(out.pass_key), out.text)
}

/// Reads the syllable counts (`syllables.json` of the VIMEK model bundle) and makes them
/// available to every engine. Returns the number of written forms read, 0 on failure.
pub fn load_counts(json: &[u8]) -> usize {
    let Ok(table) = serde_json::from_slice::<std::collections::HashMap<String, Vec<(String, u32)>>>(json) else {
        return 0;
    };
    let counts = SyllableCounts::from_pairs(table.into_values().flatten());
    let n = counts.len();
    if n > 0 {
        install_syllable_counts(Arc::new(counts));
    }
    n
}

fn engine<'a>(handle: jlong) -> Option<&'a mut Engine> {
    // SAFETY: handles come from `nativeNew` and are freed only by `nativeFree`; the keyboard
    // calls one engine from its main thread.
    unsafe { (handle as *mut Engine).as_mut() }
}

fn reply(env: &mut JNIEnv, out: &Output) -> jstring {
    env.new_string(encode(out)).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeNew(_env: JNIEnv, _class: JClass, method: jint) -> jlong {
    Box::into_raw(Box::new(Engine::new(options(method)))) as jlong
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeFree(_env: JNIEnv, _class: JClass, handle: jlong) {
    if handle != 0 {
        // SAFETY: see `engine`; freed once.
        drop(unsafe { Box::from_raw(handle as *mut Engine) });
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetMethod(_env: JNIEnv, _class: JClass, handle: jlong, method: jint) {
    if let Some(e) = engine(handle) {
        e.set_options(options(method));
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeKey(mut env: JNIEnv, _class: JClass, handle: jlong, code: jint) -> jstring {
    let out = match (engine(handle), char::from_u32(code as u32)) {
        (Some(e), Some(c)) => e.key(Key::Char(c)),
        _ => Output::pass(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeBackspace(mut env: JNIEnv, _class: JClass, handle: jlong) -> jstring {
    let out = engine(handle).map_or_else(Output::pass, |e| e.key(Key::Backspace));
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeReset(_env: JNIEnv, _class: JClass, handle: jlong) {
    if let Some(e) = engine(handle) {
        e.key(Key::Break);
        e.reset();
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetVietnamese(_env: JNIEnv, _class: JClass, handle: jlong, on: jboolean) {
    if let Some(e) = engine(handle) {
        e.set_vietnamese(on != 0);
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeLoadCounts(env: JNIEnv, _class: JClass, json: JByteArray) -> jint {
    match env.convert_byte_array(&json) {
        Ok(bytes) => load_counts(&bytes) as jint,
        Err(_) => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeVersion<'a>(env: JNIEnv<'a>, _class: JClass) -> JString<'a> {
    env.new_string(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(e: &mut Engine, keys: &str) -> String {
        let mut doc: Vec<char> = Vec::new();
        for c in keys.chars() {
            let out = e.key(Key::Char(c));
            doc.truncate(doc.len() - out.backspaces);
            doc.extend(out.text.chars());
            if out.pass_key {
                doc.push(c);
            }
        }
        doc.into_iter().collect()
    }

    #[test]
    fn telex_with_touch_typo_repair() {
        assert!(load_counts(r#"{"cua": [["của", 1544397], ["cửa", 78975]], "la": [["là", 3000000]]}"#.as_bytes()) > 0);
        let mut e = Engine::new(options(0));
        assert_eq!(typed(&mut e, "vieetj nam "), "việt nam ");
        assert_eq!(typed(&mut e, "ciar "), "của ");
        let out = e.key(Key::Char('x'));
        assert_eq!(encode(&out), "0,1,");
        assert_eq!(load_counts(b"not json"), 0);
    }
}
