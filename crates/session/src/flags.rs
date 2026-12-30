//! Choices from the command line that code far from `main` needs: the renderer, how
//! RemoteApp windows are enlarged and marked, and the `--debug` topics. Set once by `main`,
//! before anything reads them.

use std::sync::OnceLock;

use crate::cli::{Options, Renderer};
use crate::render::{EnlargeFilter, SHARPEN};

struct Flags {
    shm: bool,
    enlarging: (EnlargeFilter, u32),
    plain_windows: bool,
    debug: Vec<String>,
}

static FLAGS: OnceLock<Flags> = OnceLock::new();

/// Record the options' flags (the first call counts). `RUSTYTSC_DEBUG` adds `--debug`
/// topics too, for sessions started by rustytsc (the manager passes no switches); the
/// log names the ones it added, so a variable left in a profile shows.
pub fn set(o: &Options) {
    let env = std::env::var_os("RUSTYTSC_DEBUG").map(|v| env_topics(&v.to_string_lossy())).unwrap_or_default();
    let (debug, added) = merge_topics(&o.debug, env);
    if !added.is_empty() {
        eprintln!("RUSTYTSC_DEBUG adds the debug topics {}", added.join(", "));
    }
    let _ = FLAGS.set(Flags { shm: o.renderer == Renderer::Shm, enlarging: enlarging_of(o), plain_windows: o.plain_windows, debug });
    elapsed(); // timestamps count from here
}

/// The command line's topics and the environment's, and those only the environment named.
fn merge_topics(switches: &[String], env: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut debug = switches.to_vec();
    let mut added = Vec::new();
    for t in env {
        if !debug.contains(&t) {
            debug.push(t.clone());
            added.push(t);
        }
    }
    (debug, added)
}

/// The known topics in `RUSTYTSC_DEBUG` (comma-separated); unknown ones are named and
/// skipped (a variable shouldn't stop the session).
fn env_topics(v: &str) -> Vec<String> {
    v.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .filter(|t| {
            let known = crate::cli::DEBUG_TOPICS.contains(t);
            if !known {
                eprintln!("RUSTYTSC_DEBUG: unknown topic {t} ({})", crate::cli::DEBUG_TOPICS.join(", "));
            }
            known
        })
        .map(String::from)
        .collect()
}

/// `--enlarge-filter` and `--sharpen` (percent), or their defaults.
pub fn enlarging() -> (EnlargeFilter, u32) {
    FLAGS.get().map_or((EnlargeFilter::default(), SHARPEN), |f| f.enlarging)
}

fn enlarging_of(o: &Options) -> (EnlargeFilter, u32) {
    (o.enlarge_filter, o.sharpen.unwrap_or(SHARPEN))
}

/// `--plain-windows`: nothing marks RemoteApp windows as the remote computer's.
pub fn plain_windows() -> bool {
    FLAGS.get().is_some_and(|f| f.plain_windows)
}

/// `--renderer=shm`: draw on the CPU.
pub fn shm() -> bool {
    FLAGS.get().is_some_and(|f| f.shm)
}

/// Is this `--debug` topic on?
pub fn debug(topic: &str) -> bool {
    FLAGS.get().is_some_and(|f| f.debug.iter().any(|t| t == topic))
}

/// Seconds since the process started (first asked), for timestamps in debug logs.
pub fn elapsed() -> f64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

#[cfg(test)]
mod tests {
    #[test]
    fn topics_from_the_environment() {
        assert_eq!(super::env_topics(" cursor, host ,,nope"), ["cursor", "host"]);
        assert!(super::env_topics("").is_empty());
    }

    /// Review 2026-12-20 #45: the topics only the environment named are the ones logged.
    #[test]
    fn the_environment_adds_to_the_switches() {
        let (all, added) = super::merge_topics(&["host".into()], vec!["host".into(), "audio".into()]);
        assert_eq!((all, added), (vec!["host".to_string(), "audio".into()], vec!["audio".to_string()]));
    }
}
