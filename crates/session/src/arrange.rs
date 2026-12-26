//! Where the local monitors are and which is the primary one, as the user says: asked
//! only where the desktop doesn't tell ([`crate::outputs::doubt`]), in the launcher's
//! dialog when it started the session, else on the terminal; and with `--arrange`.
//!
//! An answer holds for the same monitors in the same reported places. It is kept in
//! `$XDG_CONFIG_HOME/rustytsc/monitors` (else `~/.config/rustytsc/monitors`), a line for
//! each arrangement: the monitors as reported, the primary one's ID and, where the
//! desktop's places can't be right, their places (`x,y x,y`, by ID), else `-`. With
//! `/public` it holds for this session only.

use std::path::PathBuf;
use std::sync::Mutex;

use layout::Place;
use promptproto::{Screen, ScreensAnswer, ToLauncher, ToSession};

use crate::outputs::{doubt, primary, source, Doubt, LocalOutput, Source};
use crate::prompt::clean;

/// Said when the arrangement is a guess and nobody can be asked.
pub const GUESSED: &str = "this desktop doesn't say how its monitors lie or which is the primary one: this is a guess, and rustytsc-session --arrange sets it";

/// The furthest from 0 a monitor's place may be.
const FURTHEST: i32 = 100_000;

fn near(v: i32) -> bool {
    (-FURTHEST..=FURTHEST).contains(&v)
}

/// What the user said of an arrangement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub primary: u32,
    /// The monitors' places by ID, where the desktop's can't be right.
    pub places: Option<Vec<(i32, i32)>>,
}

/// This process's own answers, also those not kept.
static HERE: Mutex<Vec<(String, Said)>> = Mutex::new(Vec::new());

fn file() -> Option<PathBuf> {
    Some(crate::kept::folder()?.join("monitors"))
}

/// What the user said of the monitors in `list`, if they did.
pub fn said(list: &[LocalOutput]) -> Option<Said> {
    let key = key(list);
    let here = HERE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().rev().find(|(k, _)| *k == key).map(|(_, s)| s.clone());
    here.or_else(|| crate::kept::load(&file()?, |l| parse(l, &key, list.len())).pop())
}

/// The monitors as the compositor reports them, on one line without a tab.
fn key(list: &[LocalOutput]) -> String {
    let flat = |s: &str| clean(s, false).replace(['\t', ' '], "_");
    let one = |o: &LocalOutput| format!("{}:{}x{}@{},{}", flat(&o.info.name), o.info.logical_width, o.info.logical_height, o.reported.x, o.reported.y);
    list.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// `x,y`.
fn place(p: &str) -> Option<(i32, i32)> {
    let (x, y) = p.split_once(',')?;
    Some((x.parse().ok()?, y.parse().ok()?)).filter(|(x, y)| near(*x) && near(*y))
}

/// A line of the file that is about the `count` monitors of `key`.
fn parse(line: &str, key: &str, count: usize) -> Option<Said> {
    let [k, primary, places] = line.split('\t').collect::<Vec<_>>()[..] else { return None };
    if k != key {
        return None;
    }
    let primary = primary.parse().ok().filter(|p| (*p as usize) < count)?;
    let places = match places {
        "-" => None,
        list => Some(list.split(' ').map(place).collect::<Option<Vec<_>>>().filter(|p| p.len() == count)?),
    };
    Some(Said { primary, places })
}

fn written(key: &str, said: &Said) -> String {
    let places = said.places.as_ref().map_or_else(|| "-".to_string(), |p| p.iter().map(|(x, y)| format!("{x},{y}")).collect::<Vec<_>>().join(" "));
    format!("{key}\t{}\t{places}\n", said.primary)
}

/// Before a connection that uses the monitors: ask, where the desktop doesn't say what
/// it needs (where they are only for one over `several`) and the user hasn't. In the
/// launcher's dialog, or on the terminal the session was started from; with neither
/// ([`crate::prompt::attended`]) the guess is only noted. Whether a question was asked.
pub fn ask_if_unsure(list: &[LocalOutput], several: bool, keep: bool) -> bool {
    if source(list) != Source::Guess {
        return false;
    }
    let d = doubt(list);
    if !(d.primary || d.places && several) {
        return false;
    }
    if !crate::launcher::present() && !crate::prompt::attended() {
        eprintln!("note: {GUESSED}");
        return false;
    }
    match put(list, d, keep) {
        Some(s) => accept(list, s, keep),
        None => eprintln!("monitors: not said; guessing"),
    }
    true
}

/// `--arrange`: ask now, whatever was said before.
pub fn set(list: &[LocalOutput], keep: bool) -> Result<(), String> {
    let d = doubt(list);
    if !d.places && !d.primary {
        println!("The desktop says where its monitors are and which is the primary one: there is nothing to set.");
        return Ok(());
    }
    match put(list, d, keep) {
        Some(s) => accept(list, s, keep),
        None => eprintln!("monitors: nothing changed"),
    }
    Ok(())
}

/// Put the question where the session's others go.
fn put(list: &[LocalOutput], doubt: Doubt, keep: bool) -> Option<Said> {
    if crate::launcher::present() {
        ask(list, doubt, keep)
    } else {
        ask_on_terminal(list, doubt)
    }
}

/// Use the answer from here on, and keep it for the next sessions.
fn accept(list: &[LocalOutput], said: Said, keep: bool) {
    let key = key(list);
    let name = list.iter().find(|o| o.info.id == said.primary).map_or("", |o| o.info.name.as_str());
    eprintln!("monitors: {} is the primary one, as you say{}", clean(name, false), if said.places.is_some() { ", and they lie as you say" } else { "" });
    if keep {
        let line = written(&key, &said);
        let kept = file().ok_or("no settings folder".to_string()).and_then(|p| crate::kept::change(&p, |l| l.split('\t').next() == Some(&key), &line));
        if let Err(e) = kept {
            eprintln!("monitors: couldn't keep the answer: {}", clean(&e, false));
        }
    }
    HERE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((key, said));
}

/// Where each monitor is shown when the question opens: as in use, or side by side in
/// the order of their IDs when that puts one over another.
fn start(places: &[Place]) -> Vec<Place> {
    let over = places.iter().enumerate().any(|(i, a)| places[..i].iter().any(|b| a.overlaps(b)));
    if !over {
        return places.to_vec();
    }
    let mut x = 0;
    let beside = |p: &Place| {
        let here = Place { x, y: 0, ..*p };
        x += p.width;
        here
    };
    places.iter().map(beside).collect()
}

fn places(list: &[LocalOutput]) -> Vec<Place> {
    list.iter().map(|o| Place { x: o.info.logical_x, y: o.info.logical_y, width: o.info.logical_width, height: o.info.logical_height }).collect()
}

fn ask(list: &[LocalOutput], doubt: Doubt, remember: bool) -> Option<Said> {
    let start = if doubt.places { start(&places(list)) } else { places(list) };
    let screens = list
        .iter()
        .zip(&start)
        .map(|(o, p)| Screen { id: o.info.id, x: p.x, y: p.y, width: p.width, height: p.height, pixels: (o.info.pixel_width, o.info.pixel_height), name: clean(&o.info.name, false), model: clean(&o.model, false) })
        .collect();
    let answer = crate::launcher::ask(|id| ToLauncher::Screens { id, places: doubt.places, choose: doubt.primary, remember, primary: primary(list), screens })?;
    let ToSession::Screens { answer: Some(a), .. } = answer else { return None };
    let said = read(&a, &start, doubt);
    if said.is_none() {
        eprintln!("monitors: the answer doesn't fit them");
    }
    said
}

/// The launcher's answer for monitors that were at `start`, if it fits them: each once,
/// none over another.
fn read(a: &ScreensAnswer, start: &[Place], doubt: Doubt) -> Option<Said> {
    if a.primary as usize >= start.len() {
        return None;
    }
    if !doubt.places {
        return Some(Said { primary: a.primary, places: None });
    }
    let mut moved: Vec<Place> = Vec::new();
    for (id, p) in start.iter().enumerate() {
        let mut its = a.places.iter().filter(|(i, _, _)| *i as usize == id);
        let (Some(&(_, x, y)), None) = (its.next(), its.next()) else { return None };
        if !near(x) || !near(y) {
            return None;
        }
        let place = Place { x, y, ..*p };
        if moved.iter().any(|m| m.overlaps(&place)) {
            return None;
        }
        moved.push(place);
    }
    (a.places.len() == start.len()).then(|| Said { primary: a.primary, places: Some(moved.iter().map(|p| (p.x, p.y)).collect()) })
}

/// The question on a terminal: their order from left to right, or each one's place, and
/// the primary one's ID.
fn ask_on_terminal(list: &[LocalOutput], doubt: Doubt) -> Option<Said> {
    crate::prompt::tell("This desktop doesn't say everything about your monitors (Enter: not now, and it is guessed):");
    for o in list {
        crate::prompt::tell(&format!("  {}: {} {} ({}x{})", o.info.id, clean(&o.info.name, false), clean(&o.model, false), o.info.pixel_width, o.info.pixel_height));
    }
    let places = match doubt.places {
        true => {
            crate::prompt::tell("Where they are: their numbers from left to right (such as 1,0), or the X,Y position of each, in the order above (such as 0,0 1920,-200).");
            let sizes = places(list);
            let typed = crate::prompt::line("Positions: ", true)?;
            Some(typed_places(&typed, &sizes).or_else(|| in_order(&typed, &sizes))?)
        }
        false => None,
    };
    let primary = match doubt.primary {
        true => crate::prompt::line("The primary monitor's number: ", true)?.trim().parse().ok().filter(|p| (*p as usize) < list.len())?,
        false => primary(list),
    };
    Some(Said { primary, places })
}

/// Each monitor's place, as typed: `x,y` for each, spaces between; none over another.
fn typed_places(typed: &str, sizes: &[Place]) -> Option<Vec<(i32, i32)>> {
    let all: Vec<(i32, i32)> = typed.split_whitespace().map(place).collect::<Option<_>>()?;
    let lie: Vec<Place> = sizes.iter().zip(&all).map(|(s, (x, y))| Place { x: *x, y: *y, ..*s }).collect();
    let over = lie.iter().enumerate().any(|(i, a)| lie[..i].iter().any(|b| a.overlaps(b)));
    (all.len() == sizes.len() && !over).then_some(all)
}

/// The monitors side by side in the order typed, which names each once.
fn in_order(typed: &str, sizes: &[Place]) -> Option<Vec<(i32, i32)>> {
    let order: Vec<usize> = typed.split([',', ' ']).filter(|n| !n.is_empty()).map(|n| n.parse().ok()).collect::<Option<_>>()?;
    let mut out = vec![None; sizes.len()];
    let mut x = 0;
    for id in order {
        let slot = out.get_mut(id).filter(|s| s.is_none())?;
        *slot = Some((x, 0));
        x += sizes[id].width;
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: Doubt = Doubt { places: true, primary: true };

    fn at(x: i32, y: i32) -> Place {
        Place { x, y, width: 1920, height: 1080 }
    }

    #[test]
    fn an_answer_is_read_back_for_its_monitors_only() {
        let key = "DP-1:1920x1080@0,0 DP-2:1920x1080@0,0";
        for said in [Said { primary: 1, places: None }, Said { primary: 0, places: Some(vec![(0, 0), (-1920, 40)]) }] {
            let line = written(key, &said);
            assert_eq!(parse(line.trim_end(), key, 2), Some(said));
            assert_eq!(parse(line.trim_end(), "DP-1:1920x1080@0,0", 1), None);
        }
        for bad in ["2\t-", "x\t-", "0\t0,0", "0\t0,0 1", "0\t0,0 999999,0", "0"] {
            assert_eq!(parse(&format!("{key}\t{bad}"), key, 2), None, "{bad}");
        }
    }

    #[test]
    fn an_answer_that_doesnt_fit_the_monitors_isnt_used() {
        let two = [at(0, 0), at(1920, 0)];
        let a = |primary, places: &[(u32, i32, i32)]| ScreensAnswer { primary, places: places.to_vec() };
        assert_eq!(read(&a(1, &[(1, 0, 0), (0, 1920, 0)]), &two, BOTH), Some(Said { primary: 1, places: Some(vec![(1920, 0), (0, 0)]) }));
        // Only the primary was asked for: the places stay the desktop's.
        assert_eq!(read(&a(0, &[]), &two, Doubt { places: false, primary: true }), Some(Said { primary: 0, places: None }));
        for bad in [a(2, &[(0, 0, 0), (1, 1920, 0)]), a(0, &[(0, 0, 0)]), a(0, &[(0, 0, 0), (0, 1920, 0)]), a(0, &[(0, 0, 0), (1, 100, 0)]), a(0, &[(0, 0, 0), (1, i32::MIN, 0)]), a(0, &[(0, 0, 0), (1, 1920, 0), (2, 9000, 0)])] {
            assert_eq!(read(&bad, &two, BOTH), None, "{bad:?}");
        }
    }

    #[test]
    fn monitors_over_each_other_start_side_by_side() {
        assert_eq!(start(&[at(0, 0), at(0, 0)]), [at(0, 0), at(1920, 0)]);
        assert_eq!(start(&[at(0, 0), at(-1920, 0)]), [at(0, 0), at(-1920, 0)]);
        let two = [at(0, 0), at(0, 0)];
        assert_eq!(in_order("1, 0", &two), Some(vec![(1920, 0), (0, 0)]));
        for bad in ["", "1", "0,0", "0,2", "0,1,1", "a,b"] {
            assert_eq!(in_order(bad, &two), None, "{bad:?}");
        }
        // Or the place of each: with an offset, a gap; "1,0" stays an order.
        assert_eq!(typed_places("0,0  2000,-200", &two), Some(vec![(0, 0), (2000, -200)]));
        for bad in ["1,0", "1, 0", "0,0", "0,0 100,0", "0,0 1920,0 5000,0", "0,0 1920", "0,0 999999,0"] {
            assert_eq!(typed_places(bad, &two), None, "{bad:?}");
        }
    }
}
