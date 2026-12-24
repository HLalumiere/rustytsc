//! The user's folders, for every crate that keeps something in one.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The XDG base folder `var` names (`XDG_DATA_HOME`, say), else `fallback` in the home
/// folder (`HOME`'s, else the account's own). A value that isn't an absolute path is
/// ignored, as the XDG specification says: it would put the user's files under whatever
/// folder the program was started in, which others may write to. `None` without either.
pub fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
    choose(std::env::var_os(var), std::env::home_dir(), fallback)
}

fn choose(var: Option<OsString>, home: Option<PathBuf>, fallback: &str) -> Option<PathBuf> {
    let absolute = |p: &PathBuf| Path::is_absolute(p);
    var.map(PathBuf::from).filter(absolute).or_else(|| home.filter(absolute).map(|h| h.join(fallback)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_folders_count() {
        let c = |var: Option<&str>, home: Option<&str>| choose(var.map(Into::into), home.map(Into::into), ".local/share");
        let at = |p: &str| Some(PathBuf::from(p));
        assert_eq!(c(Some("/data"), Some("/home/me")), at("/data"));
        for var in [None, Some(""), Some("data"), Some("./data")] {
            assert_eq!(c(var, Some("/home/me")), at("/home/me/.local/share"), "{var:?}");
            for home in [None, Some(""), Some("me")] {
                assert_eq!(c(var, home), None, "{var:?} {home:?}");
            }
        }
    }
}
