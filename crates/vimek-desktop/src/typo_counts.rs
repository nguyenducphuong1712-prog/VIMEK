//! Syllable counts for typo repair, read from the AI suggestion bundle.
//!
//! `suggest/models/lm/syllables.json` maps each unmarked syllable to its written forms and how
//! often each occurs (`{"hoang": [["hoàng", 146999], ...]}`). Typo repair in `vimek-core` uses
//! those counts to pick the word a slip came from and to leave common English alone. Without the
//! bundle (x86, or the AI files missing), typo repair stays off.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use vimek_core::{install_syllable_counts, SyllableCounts};

/// Reads the counts from a models directory (`.../suggest/models`).
pub fn read(models_dir: &Path) -> Option<SyllableCounts> {
    let text = std::fs::read_to_string(models_dir.join("lm").join("syllables.json")).ok()?;
    let table: std::collections::HashMap<String, Vec<(String, u32)>> = serde_json::from_str(&text).ok()?;
    let counts = SyllableCounts::from_pairs(table.into_values().flatten());
    (!counts.is_empty()).then_some(counts)
}

/// Reads the counts on a background thread and makes them available to every engine, so start-up
/// and typing never wait for the file. Typo repair starts working once they are in.
pub fn install_in_background(models_dir: Option<PathBuf>) {
    let Some(dir) = models_dir else { return };
    let _ = std::thread::Builder::new().name("vimek-typo-counts".into()).spawn(move || {
        if let Some(counts) = read(&dir) {
            install_syllable_counts(Arc::new(counts));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_bundle_format() {
        let dir = std::env::temp_dir().join(format!("vimek-typo-counts-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("lm")).unwrap();
        std::fs::write(dir.join("lm").join("syllables.json"), r#"{"hoang": [["hoàng", 7], ["hoang", 2]], "over": [["over", 3]]}"#).unwrap();
        let counts = read(&dir).expect("counts");
        assert_eq!(counts.get("hoàng"), 7);
        assert_eq!(counts.get("over"), 3);
        assert!(read(&dir.join("missing")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
