//! JNI bridge for the Android keyboard: one VIMEK session per keyboard (Telex or VNI) with typo
//! repair for touch screens that weighs each word with the one before it (`session`), from
//! syllable counts and a table of syllable pairs (`lm`). No neural network.
//!
//! Each key returns what the keyboard must do, encoded as `"<backspaces>,<pass>,<text>"`:
//! delete `backspaces` characters before the cursor, insert `text`, then type the key itself if
//! `pass` is 1.

pub mod lm;
pub mod session;

use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use std::sync::OnceLock;
use vimek_core::{InputMethod, Options, Output};

pub use lm::Lm;
pub use session::{Session, Tuning};

pub fn options(method: jint) -> Options {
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

static TABLES: OnceLock<Lm> = OnceLock::new();

/// The tables, once loaded.
pub fn tables() -> Option<&'static Lm> {
    TABLES.get()
}

/// Reads the syllable counts (`syllables.json`) and, when given, the pair table
/// (`collocations.bin` with the LM `config.json` that numbers its syllables). Returns the number
/// of syllables read, 0 on failure.
pub fn load_tables(syllables: &[u8], vocab: Option<&[u8]>, pairs: Option<&[u8]>) -> usize {
    let lm = Lm::load(syllables, vocab, pairs);
    Lm::release_freed_memory();
    let Some(lm) = lm else { return 0 };
    let n = lm.count_syllables();
    let _ = TABLES.set(lm);
    n
}

fn session<'a>(handle: jlong) -> Option<&'a mut Session> {
    // SAFETY: handles come from `nativeNew` and are freed only by `nativeFree`; the keyboard
    // calls one session from its main thread.
    unsafe { (handle as *mut Session).as_mut() }
}

fn reply(env: &mut JNIEnv, out: &Output) -> jstring {
    env.new_string(encode(out)).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

fn bytes(env: &JNIEnv, array: &JByteArray) -> Option<Vec<u8>> {
    if array.is_null() {
        return None;
    }
    env.convert_byte_array(array).ok().filter(|b| !b.is_empty())
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeNew(_env: JNIEnv, _class: JClass, method: jint) -> jlong {
    Box::into_raw(Box::new(Session::new(options(method)))) as jlong
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeFree(_env: JNIEnv, _class: JClass, handle: jlong) {
    if handle != 0 {
        // SAFETY: see `session`; freed once.
        drop(unsafe { Box::from_raw(handle as *mut Session) });
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetMethod(_env: JNIEnv, _class: JClass, handle: jlong, method: jint) {
    if let Some(s) = session(handle) {
        s.set_options(options(method));
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetRepair(_env: JNIEnv, _class: JClass, handle: jlong, on: jboolean) {
    if let Some(s) = session(handle) {
        s.repair = on != 0;
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetPlain(_env: JNIEnv, _class: JClass, handle: jlong, on: jboolean) {
    if let Some(s) = session(handle) {
        s.tuning.plain = on != 0;
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeKey(mut env: JNIEnv, _class: JClass, handle: jlong, code: jint) -> jstring {
    let out = match (session(handle), char::from_u32(code as u32)) {
        (Some(s), Some(c)) => s.key(c, tables()),
        _ => Output::pass(),
    };
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeBackspace(mut env: JNIEnv, _class: JClass, handle: jlong) -> jstring {
    let out = session(handle).map_or_else(Output::pass, |s| s.backspace());
    reply(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeReset(mut env: JNIEnv, _class: JClass, handle: jlong, before: JString) {
    let text: String = if before.is_null() { String::new() } else { env.get_string(&before).map(Into::into).unwrap_or_default() };
    if let Some(s) = session(handle) {
        s.reset(&text);
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetVietnamese(_env: JNIEnv, _class: JClass, handle: jlong, on: jboolean) {
    if let Some(s) = session(handle) {
        s.set_vietnamese(on != 0);
    }
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeLoadTables(
    env: JNIEnv,
    _class: JClass,
    syllables: JByteArray,
    vocab: JByteArray,
    pairs: JByteArray,
) -> jint {
    let Some(syl) = bytes(&env, &syllables) else { return 0 };
    let vocab = bytes(&env, &vocab);
    let pairs = bytes(&env, &pairs);
    load_tables(&syl, vocab.as_deref(), pairs.as_deref()) as jint
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeVersion<'a>(env: JNIEnv<'a>, _class: JClass) -> JString<'a> {
    env.new_string(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYL: &str = r#"{"viet": [["việt", 90000]], "nam": [["nam", 80000]], "nma": [["nma", 3]],
        "con": [["con", 200000]], "ca": [["cá", 40000], ["cả", 90000], ["ca", 30000]],
        "cua": [["của", 1544397], ["cửa", 78975]], "la": [["là", 3000000]]}"#;

    fn typed(s: &mut Session, lm: Option<&Lm>, keys: &str) -> String {
        let mut doc: Vec<char> = Vec::new();
        for c in keys.chars() {
            let out = if c == '<' { s.backspace() } else { s.key(c, lm) };
            if c == '<' && out.pass_key {
                doc.pop();
            }
            doc.truncate(doc.len() - out.backspaces);
            doc.extend(out.text.chars());
            if out.pass_key && c != '<' {
                doc.push(c);
            }
        }
        doc.into_iter().collect()
    }

    #[test]
    fn telex_with_touch_typo_repair() {
        let lm = Lm::load(SYL.as_bytes(), None, None).unwrap();
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "vieetj nam "), "việt nam ");
        assert_eq!(typed(&mut s, Some(&lm), "ciar "), "của ");
        assert_eq!(encode(&s.key('x', Some(&lm))), "0,1,");
        assert!(Lm::load(b"not json", None, None).is_none());
    }

    #[test]
    fn backspace_right_after_a_repair_puts_the_keys_back() {
        let lm = Lm::load(SYL.as_bytes(), None, None).unwrap();
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "ciar "), "của ");
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "ciar <"), "ciar ");
    }

    #[test]
    fn without_tables_nothing_is_repaired() {
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, None, "ciar "), "ciar ");
    }

    /// With the real tables of the VIMEK bundle (`VIMEK_LM_DIR` = its `ds-syllable-lm-v8`).
    #[test]
    fn the_word_before_is_repaired_once_the_next_one_is_typed() {
        let Ok(dir) = std::env::var("VIMEK_LM_DIR") else {
            eprintln!("VIMEK_LM_DIR not set: skipped");
            return;
        };
        let read = |f: &str| std::fs::read(format!("{dir}/{f}")).expect("table");
        let lm = Lm::load(&read("syllables.json"), Some(&read("config.json")), Some(&read("collocations.bin"))).unwrap();
        assert!(lm.pairs() > 100_000);
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "Xos "), "Xó ");
        assert_eq!(typed(&mut s, Some(&lm), "Xos lex "), "Có lẽ ");
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "quam taam "), "quan tâm ");
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "vieetj nma "), "việt nam ");
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "vieetj nma <"), "việt nma ");
        assert_eq!(typed(&mut s, Some(&lm), "vieetj nma <hay "), "việt nma hay ");
        // Words typed right are left alone.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "hoom nay tooi ddi hocj "), "hôm nay tôi đi học ");
    }
}
