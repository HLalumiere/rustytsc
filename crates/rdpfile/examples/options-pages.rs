//! The facts of the wiki's connection option pages, from the settings catalog.
//!
//! The pages themselves are written by hand, for people (the wiki's `*-Options.md`); this
//! keeps their facts true to the code:
//! - `options-pages tables OUT_DIR` writes each page's reference table
//!   (`<Page>-Options.table.md`: setting, `.rdp` line, switch, default) and the whole of
//!   `Unsupported-Options.md`. `bash scripts/wiki-options.sh WIKI_DIR` splices the tables
//!   into the pages, between their `<!-- generated -->` markers. Run it at each docs pass.
//! - `options-pages raw OUT_DIR` writes everything the catalog, its tips and its risks
//!   say about each setting, page by page: the material for writing or checking a page,
//!   not for publishing.

use std::fmt::Write as _;

use rdpfile::catalog::{self, Applies, Default, Need, Page, Protocol, Setting, Trust, Widget};
use rdpfile::{tips, ValueType};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(mode), Some(out)) = (args.first(), args.get(1)) else {
        eprintln!("usage: options-pages tables|raw OUT_DIR");
        std::process::exit(2);
    };
    let out = std::path::Path::new(&out);
    let write = |name: &str, text: String| {
        let path = out.join(name);
        std::fs::write(&path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        println!("{}", path.display());
    };
    match mode.as_str() {
        "tables" => {
            for p in Page::ALL {
                write(&format!("{}.table.md", page_name(p)), table(p));
            }
            write("Unsupported-Options.md", unsupported());
        }
        "raw" => {
            write("Connection-Options.md", index());
            for p in Page::ALL {
                write(&format!("{}.md", page_name(p)), page(p));
            }
        }
        _ => {
            eprintln!("usage: options-pages tables|raw OUT_DIR");
            std::process::exit(2);
        }
    }
}

/// A page's reference table: every setting on it, as the dialog orders them.
fn table(p: Page) -> String {
    let mut t = String::from("| Setting | In a connection file | Switch | Default | Protocols |\n|---|---|---|---|---|\n");
    for s in catalog::page(p).filter(|s| shown(s)) {
        let switches: Vec<String> = s.switch.iter().chain(s.option.iter()).map(|w| format!("`{w}`")).collect();
        let name = if s.advanced { format!("{} *(advanced)*", s.label) } else { s.label.to_string() };
        let protocols: Vec<&str> = s.protocols.iter().map(|p| p.label()).collect();
        let _ = writeln!(t, "| {name} | `{}` | {} | {} | {} |", line(s), switches.join(", "), default(s).replace('|', "\\|"), protocols.join(", "));
    }
    t
}

/// The wiki page of a dialog page: "Local-Resources-Options".
fn page_name(p: Page) -> String {
    format!("{}-Options", p.title().replace(' ', "-"))
}

/// A wiki link to a page: `[[Display Options|Display-Options]]`.
fn link(p: Page) -> String {
    format!("[[{} Options|{}]]", p.title(), page_name(p))
}

fn shown(s: &Setting) -> bool {
    s.widget != Widget::Hidden
}

fn index() -> String {
    let mut t = String::new();
    t.push_str(
        "Every setting of a connection: the connection dialog's \"Show Options\", the lines of an `.rdp` file, and the switches that override them. \
         The pages follow the dialog's pages, in its order, and each setting is described as the dialog shows it.\n\n",
    );
    t.push_str("| Page | Settings |\n|---|---|\n");
    for p in Page::ALL {
        let n = catalog::page(p).filter(|s| shown(s)).count();
        let _ = writeln!(t, "| {} | {n} |", link(p));
    }
    t.push_str(
        "\nKeys rustytsc reads but leaves alone are listed in [[Unsupported Options|Unsupported-Options]].\n\n\
         ## How to read them\n\n\
         Each setting has its name, as the dialog shows it, and its one line of help. What each choice does follows, then:\n\
         - **Default:** what applies when the file doesn't set it.\n\
         - **In an `.rdp` file:** the line that sets it. `i` is a number, `s` is text. Keys that start with `rustytsc` are rustytsc's own: mstsc ignores them, and rustytsc keeps them when it saves.\n\
         - **Switch:** the command-line switch that sets it for one connection (see [[Command Line|Command-Line]]). Any setting can also be set with `--set=\"key:type:value\"`.\n\
         - **Only when:** it has no effect unless the other settings are so; the dialog greys it out until then.\n\
         - **Security:** what the risky choice exposes. The dialog marks these settings with ⚠.\n\
         - **From a file you didn't write:** what happens when it comes from an `.rdp` file rustytsc didn't save (see [[Connection and Security|Connection-and-Security]]).\n\
         - **Advanced:** shown only with \"Show advanced settings\".\n\
         - **Not inherited:** a group in the [[connection manager|Connection-Manager]] can't set it for the connections in it.\n\
         - **No effect here:** read and kept, but it does nothing in rustytsc, and why.\n\n\
         These pages are written from rustytsc's settings catalog (`crates/rdpfile`), so they say what the code does.\n",
    );
    t
}

fn page(p: Page) -> String {
    let mut t = String::new();
    let settings: Vec<&Setting> = catalog::page(p).filter(|s| shown(s)).collect();
    let _ = writeln!(t, "The settings on the connection dialog's \"{}\" page, in its order. [[Connection Options|Connection-Options]] says how to read them.\n", p.title());
    let mut section = "";
    for s in settings {
        if s.section != section {
            section = s.section;
            let _ = writeln!(t, "## {section}\n");
        }
        setting(&mut t, s);
    }
    t.push_str(&nav(p));
    t
}

/// Previous and next pages, at the bottom.
fn nav(p: Page) -> String {
    let i = Page::ALL.iter().position(|x| *x == p).unwrap_or(0);
    let mut parts = Vec::new();
    if i > 0 {
        parts.push(format!("← {}", link(Page::ALL[i - 1])));
    }
    parts.push("[[All options|Connection-Options]]".to_string());
    if let Some(n) = Page::ALL.get(i + 1) {
        parts.push(format!("{} →", link(*n)));
    }
    format!("---\n\n{}\n", parts.join(" · "))
}

fn setting(t: &mut String, s: &Setting) {
    let _ = writeln!(t, "### {}\n", s.label);
    let _ = writeln!(t, "{}.\n", sentence(s.help));
    // What each choice does.
    if let Some(tip) = tips::tip(s.key) {
        let lines: Vec<&str> = tip.lines().filter(|l| !l.trim().is_empty()).collect();
        if lines.len() == 1 {
            let _ = writeln!(t, "{}\n", lines[0]);
        } else {
            for l in lines {
                let _ = writeln!(t, "- {l}");
            }
            t.push('\n');
        }
    }
    if let Some(c) = choices(s) {
        let _ = writeln!(t, "**Choices:** {c}\n");
    }
    let mut facts = vec![format!("**Default:** {}", default(s)), format!("**In an `.rdp` file:** `{}`", line(s))];
    let switches: Vec<String> = s.switch.iter().chain(s.option.iter()).map(|w| format!("`{w}`")).collect();
    if !switches.is_empty() {
        facts.push(format!("**Switch:** {}", switches.join(", ")));
    }
    for f in facts {
        let _ = writeln!(t, "- {f}");
    }
    if !s.needs.is_empty() {
        let _ = writeln!(t, "- **Only when:** {}", s.needs.iter().map(Need::describe).collect::<Vec<_>>().join(", and "));
    }
    if let Some(r) = tips::risk(s.key) {
        let _ = writeln!(t, "- **Security:** ⚠ {r}");
    }
    match s.trust {
        Trust::Applied => {}
        Trust::Redirection(r) => {
            let _ = writeln!(t, "- **From a file you didn't write:** off unless you allow \"{}\".", r.label());
        }
        Trust::Trusted => {
            let _ = writeln!(t, "- **From a file you didn't write:** dropped: it could weaken security or touch local files.");
        }
        Trust::Clamped => {
            let _ = writeln!(t, "- **From a file you didn't write:** applied, but it can't turn the check off.");
        }
    }
    if s.advanced {
        let _ = writeln!(t, "- **Advanced**");
    }
    if !s.inherit {
        let _ = writeln!(t, "- **Not inherited**");
    }
    if let Applies::Ignored(why) = s.applies {
        let _ = writeln!(t, "- **No effect here:** {}", sentence(why));
    }
    t.push('\n');
}

/// `help` as a sentence: capital first, no full stop (one is added).
fn sentence(s: &str) -> String {
    let s = s.trim().trim_end_matches('.');
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The `.rdp` line with a placeholder value.
fn line(s: &Setting) -> String {
    let (ty, value) = match s.ty {
        ValueType::Int => ("i", "N"),
        ValueType::Str => ("s", "TEXT"),
        ValueType::Binary => ("b", "HEX"),
    };
    let value = match s.widget {
        Widget::Switch => "1",
        Widget::ShownSwitch => "0",
        Widget::Devices(_) => "*",
        Widget::Path => "PATH",
        _ => value,
    };
    format!("{}:{ty}:{value}", s.key)
}

/// The values a setting takes, when the tip doesn't list them already.
fn choices(s: &Setting) -> Option<String> {
    let quoted = |l: &str| format!("\"{l}\"");
    match s.widget {
        Widget::Switch => Some("`1` is on, `0` is off".into()),
        Widget::ShownSwitch => Some("`0` is on, `1` is off (the key says the opposite of the name)".into()),
        Widget::Choice(opts) => Some(opts.iter().map(|(v, l)| format!("{} (`{v}`)", quoted(l))).collect::<Vec<_>>().join(", ")),
        Widget::Words(opts) => Some(opts.iter().map(|(v, l)| if v.is_empty() { format!("{} (empty)", quoted(l)) } else { format!("{} (`{v}`)", quoted(l)) }).collect::<Vec<_>>().join(", ")),
        Widget::Number { min, max, unit } => Some(format!("{min} to {max}{}", if unit.is_empty() { String::new() } else { format!(" {unit}") })),
        Widget::Devices(_) => Some("a list separated by `;`, or `*` for all; the dialog's \"Choose…\" picks them".into()),
        Widget::Monitors => Some("monitor IDs separated by `,` (`rustytsc-session /l` lists them); the dialog's \"Choose…\" picks them".into()),
        Widget::Size => Some("`1` is a window (of Width × Height), `2` is full screen".into()),
        Widget::Speed => Some("`1` to `6`, slowest to fastest; `7` detects it".into()),
        Widget::Protocol => Some(Protocol::ALL.iter().map(|p| format!("{} (`{}`)", p.label(), p.name())).collect::<Vec<_>>().join(", ")),
        Widget::Text | Widget::Path | Widget::Part | Widget::Hidden => None,
    }
}

fn default(s: &Setting) -> String {
    match (s.widget, s.default) {
        (Widget::Switch, Default::Int(v)) => if v != 0 { "On" } else { "Off" }.into(),
        (Widget::ShownSwitch, Default::Int(v)) => if v == 0 { "On" } else { "Off" }.into(),
        (Widget::Choice(opts), Default::Int(v)) => opts.iter().find(|(o, _)| *o == v).map_or_else(|| v.to_string(), |(_, l)| format!("\"{l}\"")),
        (Widget::Words(opts), Default::Str(v)) => opts.iter().find(|(o, _)| *o == v).map_or_else(|| format!("`{v}`"), |(_, l)| format!("\"{l}\"")),
        (Widget::Size, Default::Int(v)) => if v == 2 { "Full screen" } else { "A window" }.into(),
        (Widget::Speed, Default::Int(7)) => "Detect connection quality automatically".into(),
        (Widget::Monitors, _) => "All monitors".into(),
        (Widget::Protocol, Default::Str(v)) => Protocol::from_name(v).map_or_else(|| format!("`{v}`"), |p| p.label().to_string()),
        (Widget::Devices(_), Default::Str("")) => "None".into(),
        (Widget::Number { unit, .. }, Default::Int(v)) => if unit.is_empty() { v.to_string() } else { format!("{v} {unit}") },
        (_, Default::Int(v)) => v.to_string(),
        (_, Default::Str("")) => "Empty".into(),
        (_, Default::Str(v)) => format!("`{v}`"),
    }
}

fn unsupported() -> String {
    let mut t = String::from(
        "Keys of `.rdp` files that rustytsc doesn't act on, and why. A file can still hold them: rustytsc keeps them when it saves it, for mstsc.\n\n\
         ## Not in the dialog\n\n| Key | Why |\n|---|---|\n",
    );
    for (k, why) in catalog::LEFT_OUT {
        let _ = writeln!(t, "| `{k}` | {} |", sentence(why));
    }
    for s in catalog::SETTINGS.iter().filter(|s| !shown(s)) {
        if let Applies::Ignored(why) = s.applies {
            let _ = writeln!(t, "| `{}` | {} |", s.key, sentence(why));
        }
    }
    t.push_str("\n## In the dialog, with no effect here\n\nThese show in the dialog with \"no effect here\" and the reason in their tooltip.\n\n| Setting | Page | Key | Why |\n|---|---|---|---|\n");
    for s in catalog::SETTINGS.iter().filter(|s| shown(s)) {
        if let Applies::Ignored(why) = s.applies {
            // A plain link: a wiki link's `|` would split the table's cell.
            let _ = writeln!(t, "| {} | [{}]({}) | `{}` | {} |", s.label, s.page.title(), page_name(s.page), s.key, sentence(why));
        }
    }
    t.push_str("\n[[All options|Connection-Options]]\n");
    t
}
