//! Window icons from pixels (`xdg_toplevel_icon_manager_v1`): RemoteApp windows show the
//! icon their program has on the remote computer, as with mstsc.
//!
//! Only where the compositor offers the protocol (KDE Plasma 6.1 and later, for one).
//! Elsewhere, WSLg included, every window shows the application's icon from its desktop
//! entry (`scripts/install-desktop.sh`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use smithay_client_toolkit::shell::xdg::window::Window;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_shm;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::toplevel_icon::v1::client::{
    xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1},
    xdg_toplevel_icon_v1::XdgToplevelIconV1,
};

use super::App;

/// The compositor's icon manager, if it has one.
pub(super) struct ToplevelIcons {
    manager: Option<XdgToplevelIconManagerV1>,
    /// Said whether the remote computer's icons can be shown.
    told: bool,
    /// The session's first program: a window's, where nothing else is known.
    program: String,
    /// The app_ids of a program that this computer has a desktop entry for (see
    /// [`entries`]), once looked for.
    entries: Option<Entries>,
}

#[derive(Default)]
struct Entries {
    known: HashSet<String>,
    /// Only a local launcher can offer its own id. Ambiguous names have no match.
    launchers: HashMap<String, Option<String>>,
}

impl Entries {
    fn add(&mut self, id: &str, text: &str) {
        let mut group = false;
        let mut programs = None;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                group = line == "[Desktop Entry]";
            } else if group {
                let Some((key, value)) = line.split_once('=') else { continue };
                match key.trim() {
                    "Hidden" if value.trim() == "true" => return,
                    "Type" if value.trim() != "Application" => return,
                    "X-Rustytsc-RemoteApp" => programs = Some(value),
                    _ => {}
                }
            }
        }
        let Some(programs) = programs else { return };
        if id.is_empty() || id.starts_with('.') || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
            return;
        }
        for program in programs.split(';').map(str::trim) {
            let name = super::programs::program_name(program);
            if name.is_empty() || program.contains(['/', '\\']) {
                continue;
            }
            let entry = self.launchers.entry(name).or_insert_with(|| Some(id.to_string()));
            if entry.as_deref() != Some(id) {
                *entry = None;
            }
        }
    }
}

/// The app_id of `program`'s windows, once they have its icon or a desktop entry has that
/// name: not our own, whose desktop
/// entry's icon Plasma's taskbar shows whatever icon the window has (6.6). One for each
/// program, by which the taskbar groups windows, as Windows' does. (A dash, not a dot: a
/// desktop may look the part after the last dot up as a program of this computer.)
fn app_id(program: &str) -> String {
    let name: String = super::programs::program_name(program).chars().filter(char::is_ascii_alphanumeric).take(64).collect();
    format!("{}-{}", super::caps::app_id(), if name.is_empty() { "remoteapp" } else { &name })
}

/// The app_ids of programs (`<ours>-word`) that `folders` have desktop entries for, by an
/// entry's own name or its `StartupWMClass`: the user's own, for Word on the remote
/// computer, say. A window with such an app_id shows that entry's icon and name.
fn entries(folders: impl Iterator<Item = PathBuf>) -> Entries {
    let ours = app_id("x").trim_end_matches('x').to_string();
    let mut found = Entries::default();
    let mut seen = HashSet::new();
    for file in folders.filter_map(|f| std::fs::read_dir(f).ok()).flatten().flatten().map(|e| e.path()) {
        if file.extension().is_none_or(|e| e != "desktop") {
            continue;
        }
        let Some(named) = file.file_stem().and_then(|n| n.to_str()) else { continue };
        // (Only regular files, of a size an entry has: a pipe there would never end.)
        let small = std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() < 1 << 20);
        let text = if small { std::fs::read_to_string(&file).unwrap_or_default() } else { String::new() };
        let class = text.lines().find_map(|l| l.strip_prefix("StartupWMClass=")).map(|c| c.trim().to_string());
        found.known.extend([Some(named.to_string()), class].into_iter().flatten().filter(|id| id.starts_with(&ours)));
        // A higher-priority file (even Hidden=true) shadows the same id below it.
        if seen.insert(named.to_string()) {
            found.add(named, &text);
        }
    }
    found
}

/// Where desktop entries are, as the desktop finds them.
fn entry_folders() -> impl Iterator<Item = PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    // (In a Flatpak, XDG_DATA_HOME is the app's own: the user's entries are here.)
    let home = var("HOME").map(|h| PathBuf::from(h).join(".local/share"));
    let dirs = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let dirs: Vec<PathBuf> = std::env::split_paths(&dirs).collect();
    var("XDG_DATA_HOME").map(PathBuf::from).into_iter().chain(home).chain(dirs).filter(|d| d.is_absolute()).map(|d| d.join("applications"))
}

impl ToplevelIcons {
    pub(super) fn new(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        Self { manager: globals.bind(qh, 1..=1, ()).ok(), told: false, program: String::new(), entries: None }
    }

    /// The windows are those of RemoteApp program `program`.
    pub(super) fn set_program(&mut self, program: &str) {
        self.program = program.into();
    }

    /// The app_id for a window of `program` (`None`: not known) that has `icons` of the
    /// remote computer's or not. Ours, where the desktop would find no icon for another.
    pub(super) fn app_id(&mut self, program: Option<&str>, icons: bool) -> String {
        let own = app_id(program.unwrap_or(&self.program));
        let known = (icons && self.manager.is_some()) || self.entries.get_or_insert_with(|| entries(entry_folders())).known.contains(&own);
        if known { own } else { super::caps::app_id().to_string() }
    }

    /// Plasma and other desktops taking pixel icons keep their existing grouping.
    pub(super) fn launchers(&mut self) -> Option<&HashMap<String, Option<String>>> {
        if self.available() {
            return None;
        }
        let launchers = &self.entries.get_or_insert_with(|| entries(entry_folders())).launchers;
        (!launchers.is_empty()).then_some(launchers)
    }

    /// The compositor takes window icons from pixels.
    pub(super) fn available(&self) -> bool {
        self.manager.is_some()
    }

    /// Give `window` these icons (each made square), from its next commit. Returns the
    /// buffers holding them, to keep while the window lives (the protocol forbids reusing
    /// their memory). Says once per session whether the icons can be shown.
    pub(super) fn set(&mut self, window: &Window, icons: &[&freerdp::RailIcon], pool: &mut SlotPool, qh: &QueueHandle<App>) -> Vec<Buffer> {
        if icons.is_empty() {
            return Vec::new();
        }
        if !self.told {
            self.told = true;
            eprintln!(
                "remoteapp: the remote computer sends window icons; {}",
                if self.manager.is_some() { "shown on its windows" } else { "this compositor uses desktop entries instead (no xdg_toplevel_icon_manager_v1)" }
            );
        }
        let Some(manager) = &self.manager else { return Vec::new() };
        let icon = manager.create_icon(qh, ());
        let mut buffers = Vec::new();
        for i in icons {
            let side = i.width.max(i.height);
            let Ok((buffer, canvas)) = pool.create_buffer(side as i32, side as i32, side as i32 * 4, wl_shm::Format::Argb8888) else { continue };
            square_premultiplied(i, canvas);
            icon.add_buffer(buffer.wl_buffer(), 1);
            buffers.push(buffer);
        }
        // Applied with the window's next commit.
        manager.set_icon(window.xdg_toplevel(), Some(&icon));
        icon.destroy();
        buffers
    }
}

/// `--debug=rail`: save `icon` as `rustytsc-icon-<pid>-<window>-<small|big>.png` in the
/// temporary directory (a new file, readable only by you), to check how it decoded. A
/// window's icon sent again isn't saved again.
pub(super) fn save(icon: &freerdp::RailIcon, window: u32, big: bool) {
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("rustytsc-icon-{}-{window}-{}.png", std::process::id(), if big { "big" } else { "small" }));
    let rgba: Vec<u8> = icon.bgra.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let file = match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return,
        file => file,
    };
    let written = file.map_err(|e| e.to_string()).and_then(|f| {
        let mut enc = png::Encoder::new(std::io::BufWriter::new(f), icon.width, icon.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().and_then(|mut w| w.write_image_data(&rgba)).map_err(|e| e.to_string())
    });
    match written {
        Ok(()) => eprintln!("rail: saved the icon as {}", path.display()),
        Err(e) => eprintln!("rail: couldn't save the icon: {e}"),
    }
}

/// `icon` centred in a square canvas (`canvas` is side×side×4 bytes), premultiplied as
/// wl_shm's ARGB8888 is.
fn square_premultiplied(icon: &freerdp::RailIcon, canvas: &mut [u8]) {
    let (w, h) = (icon.width as usize, icon.height as usize);
    let side = w.max(h);
    canvas.fill(0);
    let (dx, dy) = ((side - w) / 2, (side - h) / 2);
    for y in 0..h {
        for x in 0..w {
            let s = &icon.bgra[(y * w + x) * 4..][..4];
            let a = u16::from(s[3]);
            let pre = |c: u8| ((u16::from(c) * a + 127) / 255) as u8;
            let d = &mut canvas[((y + dy) * side + x + dx) * 4..][..4];
            d.copy_from_slice(&[pre(s[0]), pre(s[1]), pre(s[2]), s[3]]);
        }
    }
}

impl Dispatch<XdgToplevelIconManagerV1, ()> for App {
    fn event(_: &mut Self, _: &XdgToplevelIconManagerV1, _: xdg_toplevel_icon_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // Preferred sizes: the remote computer's icons come at the sizes it has.
    }
}

impl Dispatch<XdgToplevelIconV1, ()> for App {
    fn event(_: &mut Self, _: &XdgToplevelIconV1, _: <XdgToplevelIconV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_programs_windows_have_an_app_id_of_their_own() {
        let own = super::super::caps::app_id();
        for (program, name) in [("||Word", "word"), ("notepad", "notepad"), ("C:\\Windows\\System32\\Notepad.EXE", "notepad"), ("||My App (2)", "myapp2"), ("", "remoteapp"), ("||\u{65e5}\n", "remoteapp")] {
            assert_eq!(app_id(program), format!("{own}-{name}"), "{program}");
        }
        assert!(app_id(&"x".repeat(10_000)).len() < 200);
    }

    #[test]
    fn a_program_with_a_desktop_entry_is_known() {
        let dir = std::env::temp_dir().join(format!("rustytsc-entries-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder.desktop")).unwrap();
        let (word, excel, paint) = (app_id("winword"), app_id("excel"), app_id("mspaint"));
        std::fs::write(dir.join(format!("{word}.desktop")), "[Desktop Entry]\nName=Word\n").unwrap();
        std::fs::write(dir.join("my excel.desktop"), format!("[Desktop Entry]\nStartupWMClass={excel}\n")).unwrap();
        std::fs::write(dir.join(format!("{paint}.txt")), "").unwrap();
        std::fs::write(dir.join("other.desktop"), "[Desktop Entry]\nStartupWMClass=other\n").unwrap();
        let found = entries([dir.clone(), dir.join("missing")].into_iter());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found.known, HashSet::from([word.clone(), excel]));
        let mut icons = ToplevelIcons { manager: None, told: false, program: "||winword".into(), entries: Some(found) };
        assert_eq!(icons.app_id(None, false), word, "the session's first program");
        assert_eq!(icons.app_id(Some("mspaint"), true), super::super::caps::app_id(), "no icon to show for it");
    }

    #[test]
    fn only_a_local_entry_can_offer_its_own_id() {
        let mut entries = Entries::default();
        entries.add("remote-editor", "[Desktop Entry]\nType=Application\nX-Rustytsc-RemoteApp=Edit.EXE;||Writer;\n[Desktop Action Open]\nX-Rustytsc-RemoteApp=other");
        entries.add("hidden", "[Desktop Entry]\nX-Rustytsc-RemoteApp=other\nHidden=true");
        entries.add("browser", "[Desktop Entry]\nStartupWMClass=other");
        assert_eq!(entries.launchers.len(), 2);
        assert_eq!(entries.launchers["edit"].as_deref(), Some("remote-editor"));
        assert_eq!(entries.launchers["writer"].as_deref(), Some("remote-editor"));
        entries.add("another", "[Desktop Entry]\nX-Rustytsc-RemoteApp=edit");
        assert_eq!(entries.launchers["edit"], None);
    }

    #[test]
    fn icons_are_centred_in_a_square_and_premultiplied() {
        // 2 wide, 1 high: white opaque, then white at half alpha.
        let icon = freerdp::RailIcon { width: 2, height: 1, bgra: vec![255, 255, 255, 255, 255, 255, 255, 128].into() };
        let mut canvas = vec![7u8; 2 * 2 * 4];
        square_premultiplied(&icon, &mut canvas);
        assert_eq!(&canvas[..8], &[255, 255, 255, 255, 128, 128, 128, 128], "the top row, as given");
        assert!(canvas[8..].iter().all(|&b| b == 0), "the padding row is clear");
    }
}
