//! Native boundary, syllable lattice, and full-graph language-model inference.
//!
//! A backend belongs to one worker. The runtime is loaded from beside the
//! executable only when `load` is called; missing dependencies return an error.
mod history;
mod model;
mod pipeline;
mod text;
mod unicode;

use std::path::PathBuf;

pub use pipeline::{Backend, TopInfo};

#[derive(Clone, Debug)]
pub struct Paths {
    pub boundary: PathBuf,
    pub tagger: PathBuf,
    pub lm: PathBuf,
    pub history: Option<PathBuf>,
    pub weights: Option<PathBuf>,
    pub threads: usize,
}
