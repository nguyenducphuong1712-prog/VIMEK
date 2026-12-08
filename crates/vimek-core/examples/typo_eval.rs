//! Reads one key sequence per line on stdin and prints, tab separated, what the engine types for
//! it followed by a space with typo repair off and on. Used to measure typo repair on word lists.
use std::io::{self, BufRead, Write};
use std::sync::Arc;
use vimek_core::{install_syllable_counts, Engine, InputMethod, Key, Options, SyllableCounts};

fn typed(options: Options, keys: &str) -> String {
    let mut engine = Engine::new(options);
    let mut doc: Vec<char> = Vec::new();
    for c in keys.chars().chain(std::iter::once(' ')) {
        let out = engine.key(Key::Char(c));
        doc.truncate(doc.len() - out.backspaces);
        doc.extend(out.text.chars());
        if out.pass_key {
            doc.push(c);
        }
    }
    doc.pop();
    doc.into_iter().collect()
}

/// Reads `syllables.json` of the AI bundle: `{"hoang": [["hoàng", 146999], ...], ...}`.
fn load_counts(path: &str) -> SyllableCounts {
    let text = std::fs::read_to_string(path).expect("read syllables.json");
    let table: std::collections::HashMap<String, Vec<(String, u32)>> = serde_json::from_str(&text).expect("parse");
    SyllableCounts::from_pairs(table.into_values().flatten())
}

fn main() {
    if let Ok(path) = std::env::var("VIMEK_SYLLABLES") {
        install_syllable_counts(Arc::new(load_counts(&path)));
    }
    let method = match std::env::args().nth(1).as_deref() {
        Some("vni") => InputMethod::Vni,
        _ => InputMethod::Telex,
    };
    // `touch` as the second argument: a touch keyboard (keys beside each other on a row).
    let typo_touch = std::env::args().nth(2).as_deref() == Some("touch");
    let off = Options { method, typo_repair: false, ..Options::default() };
    let on = Options { method, typo_repair: true, typo_touch, ..Options::default() };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in io::stdin().lock().lines() {
        let keys = line.unwrap();
        writeln!(out, "{keys}\t{}\t{}", typed(off, &keys), typed(on, &keys)).unwrap();
    }
}
