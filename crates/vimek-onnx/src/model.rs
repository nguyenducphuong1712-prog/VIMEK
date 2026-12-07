use anyhow::{ensure, Context, Result};
use ort::{session::Session, value::Tensor};
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path};

pub(crate) fn json(path: &Path) -> Result<Value> {
    serde_json::from_str(
        &fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?,
    )
    .with_context(|| format!("parse {}", path.display()))
}
pub(crate) fn session(path: &Path, threads: usize) -> Result<Session> {
    let builder = Session::builder()?
        .with_intra_threads(threads)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    // No memory pattern: it plans the buffers for each input shape it sees and keeps every plan,
    // and every chunk typed has its own length (300 chunks: 506 MB → 455 MB, same results).
    let mut builder = builder
        .with_inter_threads(1)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .with_memory_pattern(false)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(builder.commit_from_file(path)?)
}
pub(crate) struct CharGraph {
    pub session: Session,
    pub vocab: HashMap<char, i64>,
    pub max_len: usize,
    pub accepts_accents: bool,
}
impl CharGraph {
    pub fn load(dir: &Path, filename: &str, threads: usize, cfg: &Value) -> Result<Self> {
        let chars = cfg["vocab"]
            .as_array()
            .context("character vocabulary must be an array")?;
        let mut vocab = HashMap::new();
        for (i, v) in chars.iter().enumerate() {
            let mut chars = v.as_str().context("vocabulary entry must be text")?.chars();
            let c = chars.next().context("empty vocabulary character")?;
            ensure!(
                chars.next().is_none(),
                "character vocabulary entry has multiple characters"
            );
            vocab.insert(c, i as i64 + 2);
        }
        let max_len = cfg["model"]["max_len"]
            .as_u64()
            .context("missing character max_len")? as usize;
        ensure!(max_len >= 2, "character max_len must be at least two");
        const VI_PROBES: &[char] = &['á', 'à', 'ả', 'ã', 'ạ', 'ă', 'â', 'đ', 'ê', 'ô', 'ơ', 'ư'];
        let accepts_accents = VI_PROBES.iter().all(|c| vocab.contains_key(c));
        let session = session(&dir.join(filename), threads)?;
        ensure!(
            session.inputs().len() == 1
                && session.inputs()[0].name() == "ids"
                && session.outputs().iter().any(|out| out.name() == "logits"),
            "character graph requires ids input and logits output"
        );
        Ok(Self {
            session,
            vocab,
            max_len,
            accepts_accents,
        })
    }
    pub fn run(&mut self, text: &str, labels: usize) -> Result<Vec<f32>> {
        let chars: Vec<char> = text.chars().take(self.max_len).collect();
        if chars.is_empty() {
            return Ok(Vec::new());
        }
        let n = chars.len();
        // The graph requires two positions; otherwise every sentence has its own length.
        let mut ids = vec![0_i64; n.max(2)];
        for (i, c) in chars.into_iter().enumerate() {
            ids[i] = self.vocab.get(&c).copied().unwrap_or(1);
        }
        let input = Tensor::from_array(([1, ids.len()], ids))?;
        let outputs = self.session.run(ort::inputs!["ids" => input])?;
        let (shape, data) = outputs["logits"].try_extract_tensor::<f32>()?;
        ensure!(
            shape.len() == 3 && shape[0] == 1 && shape[1] >= n as i64 && shape[2] == labels as i64,
            "unexpected character output shape"
        );
        Ok(data[..n * labels].to_vec())
    }

    pub fn run_batch(
        &mut self,
        texts: &[String],
        labels: usize,
        batch_infer: bool,
    ) -> Result<(Vec<Vec<f32>>, usize)> {
        let char_rows: Vec<Vec<char>> = texts
            .iter()
            .map(|t| t.chars().take(self.max_len).collect())
            .collect();
        let max_n = char_rows.iter().map(Vec::len).max().unwrap_or(0);
        if max_n == 0 {
            return Ok((vec![Vec::new(); texts.len()], 0));
        }
        if !batch_infer || texts.len() == 1 {
            let mut results = Vec::with_capacity(texts.len());
            for (idx, row) in char_rows.iter().enumerate() {
                if row.is_empty() {
                    results.push(Vec::new());
                } else {
                    results.push(self.run(&texts[idx], labels)?);
                }
            }
            return Ok((results, max_n));
        }
        let non_empty: Vec<usize> = char_rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (!r.is_empty()).then_some(i))
            .collect();
        let mut results = vec![Vec::new(); texts.len()];
        if non_empty.is_empty() {
            return Ok((results, max_n));
        }
        let run_len = max_n.max(2);
        let b = non_empty.len();
        let mut ids = vec![0_i64; b * run_len];
        for (bi, &orig_k) in non_empty.iter().enumerate() {
            let base = bi * run_len;
            for (ci, c) in char_rows[orig_k].iter().enumerate() {
                ids[base + ci] = self.vocab.get(c).copied().unwrap_or(1);
            }
        }
        let input = Tensor::from_array(([b, run_len], ids))?;
        let outputs = self.session.run(ort::inputs!["ids" => input])?;
        let (shape, data) = outputs["logits"].try_extract_tensor::<f32>()?;
        ensure!(
            shape.len() == 3
                && shape[0] == b as i64
                && shape[1] >= run_len as i64
                && shape[2] == labels as i64,
            "unexpected batched character output shape"
        );
        let row_stride = (shape[1] as usize) * labels;
        for (bi, &orig_k) in non_empty.iter().enumerate() {
            let n = char_rows[orig_k].len();
            let base = bi * row_stride;
            results[orig_k] = data[base..base + n * labels].to_vec();
        }
        Ok((results, max_n))
    }
}
