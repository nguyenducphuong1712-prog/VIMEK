//! Types each line of stdin (Telex keys, words separated by spaces) into a fresh session and
//! prints what ends up on screen. `MODE`: `ctx` (two syllables, default), `uni` (counts only),
//! `core` (the engine's own one-word repair), `off`. Tables from `SYL`, `VOCAB`, `PAIRS`.
//! Tuning from `SLIP`, `MISSING`, `MARGIN`, `REAL_MARGIN`, `REAL_MIN`.
use std::io::{self, BufRead, Write};
use std::sync::Arc;
use vimek_android::{options, Lm, Session, Tuning};
use vimek_core::{install_syllable_counts, Engine, Key, Options, SyllableCounts};

fn env_f(name: &str, default: f32) -> f32 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn main() {
    let mode = std::env::var("MODE").unwrap_or_else(|_| "ctx".into());
    let read = |v: &str| std::env::var(v).ok().map(|p| std::fs::read(p).expect("read table"));
    let syl = read("SYL").expect("SYL");
    let (vocab, pairs) = if mode == "ctx" { (read("VOCAB"), read("PAIRS")) } else { (None, None) };
    let t0 = std::time::Instant::now();
    let lm = Lm::load(&syl, vocab.as_deref(), pairs.as_deref(), read("ENGLISH").as_deref()).expect("tables");
    eprintln!("tables: {} syllables, {} pairs, {} ms", lm.count_syllables(), lm.pairs(), t0.elapsed().as_millis());
    if mode == "core" {
        let table: std::collections::HashMap<String, Vec<(String, u32)>> = serde_json::from_slice(&syl).unwrap();
        install_syllable_counts(Arc::new(SyllableCounts::from_pairs(table.into_values().flatten())));
    }
    let d = Tuning::default();
    let tuning = Tuning {
        slip_cost: env_f("SLIP", d.slip_cost),
        missing_cost: env_f("MISSING", d.missing_cost),
        margin: env_f("MARGIN", d.margin),
        real_margin: env_f("REAL_MARGIN", d.real_margin),
        real_min: env_f("REAL_MIN", d.real_min as f32) as u32,
        plain: env_f("PLAIN", 1.0) > 0.0,
        plain_margin: env_f("PLAIN_MARGIN", d.plain_margin),
        unseen_margin: env_f("UNSEEN_MARGIN", d.unseen_margin),
        wide: env_f("WIDE", 1.0) > 0.0,
        wide_cost: env_f("WIDE_COST", d.wide_cost),
        double: env_f("DOUBLE", 1.0) > 0.0,
        double_cost: env_f("DOUBLE_COST", d.double_cost),
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let t1 = std::time::Instant::now();
    let mut n = 0;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let mut doc: Vec<char> = Vec::new();
        if mode == "core" || mode == "off" {
            let mut e = Engine::new(Options { typo_repair: mode == "core", ..options(0) });
            for c in line.chars() {
                let o = e.key(Key::Char(c));
                doc.truncate(doc.len() - o.backspaces);
                doc.extend(o.text.chars());
                if o.pass_key {
                    doc.push(c);
                }
            }
        } else {
            let mut s = Session::new(options(0));
            s.tuning = tuning;
            for c in line.chars() {
                n += 1;
                let o = s.key(c, Some(&lm));
                doc.truncate(doc.len() - o.backspaces);
                doc.extend(o.text.chars());
                if o.pass_key {
                    doc.push(c);
                }
            }
        }
        writeln!(out, "{}", doc.into_iter().collect::<String>()).unwrap();
    }
    if n > 0 {
        eprintln!("{} keys, {:.1} µs per key", n, t1.elapsed().as_micros() as f64 / n as f64);
    }
}
