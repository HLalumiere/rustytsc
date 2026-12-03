//! Choices from the command line that code far from `main` needs: the renderer and the
//! `--debug` topics. Set once by `main`, before anything reads them.

use std::sync::OnceLock;

use crate::cli::{Options, Renderer};

struct Flags {
    shm: bool,
    debug: Vec<String>,
}

static FLAGS: OnceLock<Flags> = OnceLock::new();

/// Record the options' flags (the first call counts).
pub fn set(o: &Options) {
    let _ = FLAGS.set(Flags { shm: o.renderer == Renderer::Shm, debug: o.debug.clone() });
}

/// `--renderer=shm`: draw on the CPU.
pub fn shm() -> bool {
    FLAGS.get().is_some_and(|f| f.shm)
}

/// Is this `--debug` topic on?
pub fn debug(topic: &str) -> bool {
    FLAGS.get().is_some_and(|f| f.debug.iter().any(|t| t == topic))
}
