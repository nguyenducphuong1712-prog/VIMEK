//! Typo repair: one slip of the fingers undone when a word ends (`haongf ` → `hoàng `).
mod common;
use common::{options, Document};
use std::sync::Arc;
use vimek_core::{InputMethod, Key, Options, SyllableCounts};

/// A small table in the shape of the AI bundle's syllable counts.
fn counts() -> Arc<SyllableCounts> {
    Arc::new(SyllableCounts::from_pairs(
        [
            ("hoàng", 146999), ("hoảng", 19490), ("hoang", 14831), ("đi", 900000), ("đì", 300),
            ("không", 1160830), ("của", 1544397), ("cửa", 78975), ("được", 2000000), ("một", 1500000),
            ("mua", 181387), ("mâu", 9888), ("là", 3000000), ("được", 2000000), ("nghiêng", 20000), ("người", 1800000), ("thể", 508247),
            ("over", 1173), ("vỏe", 3), ("hóa", 122599), ("chính", 400000),
        ]
        .into_iter()
        .map(|(f, n)| (f.to_string(), n)),
    ))
}

fn doc(o: Options) -> Document {
    let mut d = Document::new(o);
    d.engine.set_syllable_counts(Some(counts()));
    d
}

fn cases(o: impl Fn() -> Options, rows: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for &(keys, want) in rows {
        let mut d = doc(o());
        d.type_keys(keys);
        if d.text != want {
            failures.push(format!("keys {keys:?}: actual {:?}, expected {want:?}", d.text));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn swapped_keys_are_put_back_in_order() {
    cases(options, &[
        ("haongf ", "hoàng "),
        ("hkoong ", "không "),
        ("ucar ", "của "),
        ("omotj ", "một "),
        ("haongf.", "hoàng."),
        ("Haongf ", "Hoàng "),
    ]);
}

#[test]
fn a_key_pressed_twice_is_dropped() {
    cases(options, &[("ddid ", "đi "), ("dddi ", "đi "), ("ccuar ", "của "), ("muaa ", "mua ")]);
}

#[test]
fn a_key_left_out_is_added_when_clear() {
    cases(options, &[("ngieeng ", "nghiêng "), ("cinhs ", "chính ")]);
}

#[test]
fn correct_words_english_and_abbreviations_are_untouched() {
    cases(options, &[
        ("hoangf ", "hoàng "),
        ("over ", "over "),
        ("windows ", "windows "),
        ("pass ", "pas "), // the doubled s undoes the tone, as without repair
        ("ddc ", "đc "),
        ("khuan ", "khuan "),
        ("ass ", "as "),
    ]);
}

#[test]
fn repair_is_optional_and_needs_counts() {
    cases(|| Options { typo_repair: false, ..options() }, &[("haongf ", "haongf ")]);
    cases(|| Options { method: InputMethod::Telex, ..options() }, &[("haongf ", "hoàng ")]);
    // Without a table nothing is repaired.
    let mut d = Document::new(options());
    d.type_keys("haongf ");
    d.expect("haongf ");
    // In English mode nothing is repaired either.
    let mut d = doc(options());
    d.engine.set_vietnamese(false);
    d.type_keys("haongf ");
    d.expect("haongf ");
}

#[test]
fn vni_slips_are_repaired_too() {
    cases(|| Options { method: InputMethod::Vni, ..options() }, &[("haong2 ", "hoàng "), ("kho6gn ", "không ")]);
}

#[test]
fn backspace_then_escape_gives_back_the_keys_as_typed() {
    let mut d = doc(Options { escape_restores: true, ..options() });
    d.type_keys("haongf ");
    d.expect("hoàng ");
    d.key(Key::Backspace);
    d.expect("hoàng");
    d.key(Key::Escape);
    d.expect("haongf");
}

#[test]
fn touch_keyboards_fix_a_key_beside_the_one_meant() {
    let touch = || Options { typo_touch: true, ..options() };
    cases(touch, &[("ciar ", "của "), ("kaf ", "là "), ("sduwowcj ", "được "), ("hpangf ", "hoàng ")]);
    // A physical keyboard does not.
    cases(options, &[("ciar ", "ciar ")]);
    // English and plain words stay.
    cases(touch, &[("over ", "over "), ("windows ", "windows ")]);
}
