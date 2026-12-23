//! Light or dark: the system's choice (on WSL, where WSLg offers none, Windows' own
//! "app mode"), or one picked in the dialog's menu and kept in
//! `~/.config/rustytsc/appearance`.

use adw::prelude::*;
use gtk::{gio, glib};

/// The choice in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn parse(text: &str) -> Self {
        match text.trim() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn load() -> Self {
        crate::store::config_dir().and_then(|d| std::fs::read_to_string(d.join("appearance")).ok()).map_or(Self::System, |t| Self::parse(&t))
    }

    fn save(self) {
        let Some(d) = crate::store::config_dir() else { return };
        let saved = crate::store::write_setting(&d.join("appearance"), format!("{}\n", self.name()).as_bytes());
        if let Err(e) = saved {
            eprintln!("rustytsc: couldn't save the appearance: {e}");
        }
    }
}

/// Windows' "Choose your app mode" from `reg query`'s output: `Some(true)` for dark.
pub fn windows_dark(reg_output: &str) -> Option<bool> {
    let line = reg_output.lines().find(|l| l.contains("AppsUseLightTheme"))?;
    let value = line.split_whitespace().last()?;
    let n = u32::from_str_radix(value.trim_start_matches("0x"), 16).ok()?;
    Some(n == 0)
}

/// Ask Windows (on WSL, about 50 ms through interop); `None` if it can't be asked.
fn ask_windows() -> Option<bool> {
    if !promptproto::is_wsl() {
        return None;
    }
    let out = std::process::Command::new("reg.exe")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "/v", "AppsUseLightTheme"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    windows_dark(&String::from_utf8_lossy(&out.stdout))
}

fn apply(a: Appearance) {
    let sm = adw::StyleManager::default();
    let scheme = match a {
        Appearance::Light => adw::ColorScheme::ForceLight,
        Appearance::Dark => adw::ColorScheme::ForceDark,
        // The desktop's setting when it has one (through the settings portal).
        Appearance::System if sm.system_supports_color_schemes() => adw::ColorScheme::Default,
        // Else Windows' choice, where Windows is there to ask (WSL); `None` elsewhere.
        Appearance::System => match ask_windows() {
            Some(true) => adw::ColorScheme::ForceDark,
            Some(false) => adw::ColorScheme::ForceLight,
            None => adw::ColorScheme::Default,
        },
    };
    sm.set_color_scheme(scheme);
}

/// The app's own style: a setting greyed out (it depends on another) also has its row's
/// background a little darker than the window's, so it reads as off at a glance, light or
/// dark.
/// Its text then stays at 75% rather than libadwaita's 50% (`label:disabled`), which on
/// the darker background was hard to read.
/// And the small label that says a connection's protocol beside its name, in the
/// manager's tree.
/// And a drop-down that reads as a box's value, under the box's own name: the dialog's
/// protocol beside the computer. No button around it, the box is its frame.
const CSS: &str = "list.boxed-list > row:disabled { background-color: mix(@window_bg_color, black, 0.08); } \n                   list.boxed-list > row:disabled label:disabled { filter: opacity(0.75); } \n                   label.protocol-tag { font-size: 0.75em; font-weight: 700; padding: 0 5px; border-radius: 5px; background-color: alpha(currentColor, 0.12); } \n                   dropdown.inline-choice > button { min-height: 0; padding: 0; background: none; box-shadow: none; font-weight: normal; }";

/// Apply the kept choice, the app's style, and add the `app.appearance` action the menu
/// uses.
pub fn install(app: &adw::Application) {
    if let Some(display) = gtk::gdk::Display::default() {
        let css = gtk::CssProvider::new();
        css.load_from_string(CSS);
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let a = Appearance::load();
    apply(a);
    let action = gio::SimpleAction::new_stateful("appearance", Some(glib::VariantTy::STRING), &a.name().to_variant());
    action.connect_change_state(|action, value| {
        let Some(name) = value.and_then(|v| v.get::<String>()) else { return };
        let a = Appearance::parse(&name);
        apply(a);
        a.save();
        action.set_state(&a.name().to_variant());
    });
    app.add_action(&action);
}

/// The menu's Appearance section.
pub fn menu() -> gio::Menu {
    let m = gio::Menu::new();
    for (label, a) in [("Follow the _system", Appearance::System), ("_Light", Appearance::Light), ("_Dark", Appearance::Dark)] {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some("app.appearance"), Some(&a.name().to_variant()));
        m.append_item(&item);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_round_trips_and_defaults_to_the_system() {
        for a in [Appearance::System, Appearance::Light, Appearance::Dark] {
            assert_eq!(Appearance::parse(&format!("{}\n", a.name())), a);
        }
        assert_eq!(Appearance::parse(""), Appearance::System);
        assert_eq!(Appearance::parse("purple"), Appearance::System);
    }

    #[test]
    fn windows_app_mode_is_read_from_reg_query() {
        let out = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\r\n    AppsUseLightTheme    REG_DWORD    0x0\r\n\r\n";
        assert_eq!(windows_dark(out), Some(true));
        assert_eq!(windows_dark(&out.replace("0x0", "0x1")), Some(false));
        assert_eq!(windows_dark("ERROR: The system was unable to find the specified registry key or value."), None);
    }
}
