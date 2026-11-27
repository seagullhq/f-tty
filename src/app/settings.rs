//! Persistence of user preferences across launches.

use super::keybinds::{Chord, KeyBinds};
use crate::app::TabPosition;
use std::fs;
use std::path::PathBuf;

/// Terminal text size when the settings say nothing (0.875 rem at 16 px).
pub(crate) const DEFAULT_TEXT_SIZE: f32 = 14.;

/// Opacity offered the first time transparency is switched on.
const DEFAULT_OPACITY: f32 = 0.85;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SavedSettings {
    pub tabs_position: TabPosition,
    /// Program of the shell selected for new tabs (empty = auto-detect).
    pub shell: String,
    pub font: String,
    /// Terminal text size in pixels, 9..=24.
    pub text_size: f32,
    /// Side tab list width in pixels.
    pub strip: f32,
    /// Master switch for translucency; opacity and blur apply only when on.
    pub transparency: bool,
    /// Opacity of the window surfaces, 0.3..=1.0 (1.0 = opaque).
    pub opacity: f32,
    /// Blur behind the window when it is translucent (where supported).
    pub blur: bool,
    pub keybinds: KeyBinds,
}

impl Default for SavedSettings {
    fn default() -> Self {
        Self {
            tabs_position: TabPosition::Top,
            shell: String::new(),
            font: crate::FONT.to_string(),
            text_size: DEFAULT_TEXT_SIZE,
            strip: crate::ui::theme::STRIP_WIDTH.into(),
            transparency: false,
            opacity: DEFAULT_OPACITY,
            blur: false,
            keybinds: KeyBinds::default(),
        }
    }
}

/// Config file: `%APPDATA%/ftty/settings.txt` on Windows,
/// `$XDG_CONFIG_HOME/ftty/settings.txt` (or `~/.config`) elsewhere.
fn path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings.txt"))
}

/// `…/ftty`, under the platform's per-user config folder.
pub(crate) fn config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| {
        std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("AppData\\Roaming"))
    });

    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));

    base.map(|dir| dir.join("ftty"))
}

pub(crate) fn load() -> SavedSettings {
    let Some(path) = path() else {
        return SavedSettings::default();
    };
    let Ok(contents) = fs::read_to_string(path) else {
        return SavedSettings::default();
    };
    decode(&contents)
}

pub(crate) fn save(settings: &SavedSettings) {
    let Some(path) = path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, encode(settings));
}

fn encode(settings: &SavedSettings) -> String {
    let mut out = format!(
        "position={}\nshell={}\nfont={}\ntext_size={}\nstrip={}\nopacity={}\nblur={}\ntransparency={}\n",
        settings.tabs_position.label(),
        one_line(&settings.shell),
        one_line(&settings.font),
        settings.text_size,
        settings.strip,
        settings.opacity,
        settings.blur,
        settings.transparency,
    );
    for binding in settings.keybinds.entries() {
        out.push_str(&format!(
            "bind={}:{}\n",
            binding.action.name(),
            binding.chord
        ));
    }
    out
}

fn decode(contents: &str) -> SavedSettings {
    let mut settings = SavedSettings::default();
    let mut switch = None;
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim_end_matches('\r');
        match key {
            "position" => {
                if let Some(position) = TabPosition::parse(value) {
                    settings.tabs_position = position;
                }
            }
            "shell" => settings.shell = value.to_string(),
            "font" if !value.trim().is_empty() => settings.font = value.to_string(),
            "text_size" => {
                if let Ok(size) = value.parse::<f32>() {
                    settings.text_size = size.clamp(9., 24.);
                }
            }
            "strip" => {
                if let Ok(width) = value.parse::<f32>() {
                    settings.strip = width;
                }
            }
            "opacity" => {
                if let Ok(opacity) = value.parse::<f32>() {
                    settings.opacity = opacity.clamp(0.3, 1.);
                }
            }
            "blur" => settings.blur = value.trim() == "true",
            "transparency" => switch = Some(value.trim() == "true"),
            "bind" => {
                if let Some((name, chord)) = value.split_once(':')
                    && let Some(chord) = Chord::parse(chord)
                {
                    settings.keybinds.set_named(name, chord);
                }
            }
            _ => {}
        }
    }
    // Files written before the switch existed: translucent if opacity said so.
    settings.transparency =
        switch.unwrap_or_else(|| contents.contains("\nopacity=") && settings.opacity < 1.);
    settings
}

/// Values live on a single line, so a stray newline cannot corrupt the file.
fn one_line(value: &str) -> String {
    value.chars().filter(|c| *c != '\n' && *c != '\r').collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn settings_round_trip() {
        let mut saved = SavedSettings {
            tabs_position: TabPosition::Left,
            shell: "C:\\Program Files\\PowerShell\\7\\pwsh.exe".into(),
            font: "Cascadia Mono".into(),
            strip: 96.,
            text_size: 16.,
            transparency: true,
            opacity: 0.8,
            blur: true,
            keybinds: KeyBinds::default(),
        };
        saved
            .keybinds
            .set_named("new_tab", Chord::parse("ctrl+y").unwrap());
        assert_eq!(decode(&encode(&saved)), saved);
    }

    #[::core::prelude::v1::test]
    fn decode_ignores_unknown_and_invalid_values() {
        let decoded = decode(
            "position=Nowhere\nshell=/bin/zsh\nfont=\nunknown=x\nbind=nope:ctrl+a\nbind=new_tab:bad++\n",
        );
        assert_eq!(decoded.tabs_position, TabPosition::Top);
        assert_eq!(decoded.shell, "/bin/zsh");
        assert_eq!(decoded.font, SavedSettings::default().font);
        assert_eq!(decoded.keybinds, KeyBinds::default());
    }
}
