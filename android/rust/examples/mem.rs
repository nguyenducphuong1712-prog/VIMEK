//! RAM and load time of the tables: `mem <syllables.json> <config.json> <collocations.bin>`.
fn rss_kb() -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok()).unwrap_or(0)
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let before = rss_kb();
    let (s, v, p) = (std::fs::read(&a[1]).unwrap(), std::fs::read(&a[2]).unwrap(), std::fs::read(&a[3]).unwrap());
    let t = std::time::Instant::now();
    let lm = vimek_android::Lm::load(&s, Some(&v), Some(&p), a.get(4).and_then(|f| std::fs::read(f).ok()).as_deref()).unwrap();
    let ms = t.elapsed().as_millis();
    drop((s, v, p));
    vimek_android::Lm::release_freed_memory();
    println!("{} syllables, {} pairs, {} ms, RAM +{} MB", lm.count_syllables(), lm.pairs(), ms, (rss_kb() - before) / 1024);
}
