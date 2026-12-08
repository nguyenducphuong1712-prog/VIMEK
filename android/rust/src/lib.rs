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
/// of syllables read, 0 on failure. `english`: common English words, one per line.
pub fn load_tables(syllables: &[u8], vocab: Option<&[u8]>, pairs: Option<&[u8]>, english: Option<&[u8]>) -> usize {
    let lm = Lm::load(syllables, vocab, pairs, english);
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

/// The strip of choices: the words, one per line (the one on screen first); empty for none.
#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSuggestions<'a>(env: JNIEnv<'a>, _class: JClass, handle: jlong) -> JString<'a> {
    let list = session(handle).map(|s| s.suggestions().join("\n")).unwrap_or_default();
    env.new_string(list).unwrap_or_default()
}

#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeChoose(mut env: JNIEnv, _class: JClass, handle: jlong, index: jint) -> jstring {
    let out = session(handle).map_or_else(Output::default, |s| s.choose(index.max(0) as usize));
    reply(&mut env, &out)
}

/// The user's own words, one per line: never changed.
#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetUserWords(mut env: JNIEnv, _class: JClass, handle: jlong, words: JString) {
    let text: String = if words.is_null() { String::new() } else { env.get_string(&words).map(Into::into).unwrap_or_default() };
    if let Some(s) = session(handle) {
        s.set_user_words(&text);
    }
}

/// Words learned since the last call (put back with Backspace, chosen as typed), one per line.
#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeTakeLearned<'a>(env: JNIEnv<'a>, _class: JClass, handle: jlong) -> JString<'a> {
    let text = session(handle).map(|s| s.take_learned()).unwrap_or_default();
    env.new_string(text).unwrap_or_default()
}

/// Wider guessing: keys above and below, two slips in one word.
#[no_mangle]
pub extern "system" fn Java_vn_vimek_keyboard_Engine_nativeSetWide(_env: JNIEnv, _class: JClass, handle: jlong, on: jboolean) {
    if let Some(s) = session(handle) {
        s.tuning.wide = on != 0;
        s.tuning.double = on != 0;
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
    english: JByteArray,
) -> jint {
    let Some(syl) = bytes(&env, &syllables) else { return 0 };
    let vocab = bytes(&env, &vocab);
    let pairs = bytes(&env, &pairs);
    let english = bytes(&env, &english);
    load_tables(&syl, vocab.as_deref(), pairs.as_deref(), english.as_deref()) as jint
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
        let lm = Lm::load(SYL.as_bytes(), None, None, None).unwrap();
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "vieetj nam "), "việt nam ");
        assert_eq!(typed(&mut s, Some(&lm), "ciar "), "của ");
        assert_eq!(encode(&s.key('x', Some(&lm))), "0,1,");
        assert!(Lm::load(b"not json", None, None, None).is_none());
    }

    #[test]
    fn backspace_right_after_a_repair_puts_the_keys_back() {
        let lm = Lm::load(SYL.as_bytes(), None, None, None).unwrap();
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
        let lm = Lm::load(&read("syllables.json"), Some(&read("config.json")), Some(&read("collocations.bin")), std::fs::read(format!("{dir}/english.txt")).ok().as_deref()).unwrap();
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
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "vieetj nma <hay "), "việt nma hay ");
        // The strip offers the other choice; picking it puts it in and keeps it.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "caid "), "cái ");
        assert_eq!(s.suggestions(), vec!["cái", "cài", "cải", "cãi", "caid"]);
        let out = s.choose(1);
        assert_eq!((out.backspaces, out.text.as_str()), (3, "ài "));
        assert!(s.suggestions().is_empty());
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "caid ddawtj "), "cài đặt ");
        // VNI: the digits put the marks; slips are repaired the same way.
        let mut s = Session::new(options(1));
        assert_eq!(typed(&mut s, Some(&lm), "vie65t nam "), "việt nam ");
        let mut s = Session::new(options(1));
        assert_eq!(typed(&mut s, Some(&lm), "hpang2 "), "hoàng ");
        // Seen in the news (CSIS) but no syllable: still a slip.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "car csis "), "cả cái ");
        // Common English words stay.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "kind "), "kind ");
        // A word put back with Backspace is the user's own: learned, and left alone next time.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "car csis <"), "cả csis ");
        assert_eq!(s.take_learned(), "csis");
        assert_eq!(s.take_learned(), "");
        assert_eq!(typed(&mut s, Some(&lm), "csis "), "csis ");
        let mut s = Session::new(options(0));
        s.set_user_words("csis\n");
        assert_eq!(typed(&mut s, Some(&lm), "car csis "), "cả csis ");
        // ... or chosen as typed from the strip.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "caid "), "cái ");
        let last = s.suggestions().len() - 1;
        s.choose(last);
        assert_eq!(s.take_learned(), "caid");
        // A key below the right one and two keys swapped: two slips in one word.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "ddax rokfi "), "đã rồi ");
        // Words typed right are left alone.
        let mut s = Session::new(options(0));
        assert_eq!(typed(&mut s, Some(&lm), "hoom nay tooi ddi hocj "), "hôm nay tôi đi học ");
    }
}
