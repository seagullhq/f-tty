//! User settings, stored as one TOML file in the config folder.
//!
//! The file is read once at start and merged on every change: a view writes
//! only the keys it changed since it last synced, so two windows never undo
//! each other's settings. Unknown keys are kept, so newer and older versions
//! can share the file.

use super::keybinds::{Chord, KeyBinds};
use crate::app::TabPosition;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Terminal text size when the settings say nothing (0.875 rem at 16 px).
pub(crate) const DEFAULT_TEXT_SIZE: f32 = 14.;

/// Opacity offered the first time transparency is switched on.
const DEFAULT_OPACITY: f32 = 0.85;

/// Layout of the file. Bump it, with a migration, when a key changes meaning.
const SCHEMA_VERSION: i64 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SavedSettings {
    pub tabs_position: TabPosition,
    /// Program of the shell selected for new tabs (empty = auto-detect).
    pub shell: String,
    pub font: String,
    /// Terminal text size in pixels, 9..=24.
    #[serde(serialize_with = "round3")]
    pub text_size: f32,
    /// Side tab list width in pixels.
    #[serde(serialize_with = "round3")]
    pub strip: f32,
    /// Master switch for translucency; opacity and blur apply only when on.
    pub transparency: bool,
    /// Opacity of the window surfaces, 0.3..=1.0 (1.0 = opaque).
    #[serde(serialize_with = "round3")]
    pub opacity: f32,
    /// Blur behind the window when it is translucent (where supported).
    pub blur: bool,
    #[serde(with = "keybind_list")]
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

impl SavedSettings {
    /// Brings values back into the ranges the UI supports.
    fn clamped(mut self) -> Self {
        self.text_size = self.text_size.clamp(9., 24.);
        self.opacity = self.opacity.clamp(0.3, 1.);
        self
    }
}

/// Floats are written with three decimals, so 0.85 stays 0.85 in the file.
fn round3<S: Serializer>(value: &f32, serializer: S) -> Result<S::Ok, S::Error> {
    // Round in f64: rounding in f32 first would widen 0.7 to 0.6999999.
    let rounded = (f64::from(*value) * 1000.).round() / 1000.;
    serializer.serialize_f64(rounded)
}

/// Keybindings as a list of `{ action, chord }`, in table order. An action
/// can have two chords, so a map keyed by action would not do.
mod keybind_list {
    use super::*;

    #[derive(Serialize, Deserialize)]
    pub(super) struct Entry {
        pub(super) action: String,
        pub(super) chord: String,
    }

    pub(super) fn serialize<S: Serializer>(keys: &KeyBinds, s: S) -> Result<S::Ok, S::Error> {
        let list: Vec<Entry> = keys
            .entries()
            .iter()
            .map(|binding| Entry {
                action: binding.action.name().to_string(),
                chord: binding.chord.to_string(),
            })
            .collect();
        list.serialize(s)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<KeyBinds, D::Error> {
        Ok(apply(Vec::<Entry>::deserialize(d)?))
    }

    /// Lays the saved chords over the defaults. Unknown actions and invalid
    /// chords are skipped, the rest of the list still applies.
    pub(super) fn apply(list: Vec<Entry>) -> KeyBinds {
        let mut keys = KeyBinds::default();
        let mut seen: std::collections::HashMap<String, usize> = Default::default();
        for entry in list {
            // The n-th chord saved for an action goes to its n-th entry.
            let nth = seen.entry(entry.action.clone()).or_insert(0);
            let which = *nth;
            *nth += 1;
            let Some(chord) = Chord::parse(&entry.chord) else {
                continue;
            };
            let positions: Vec<usize> = keys
                .entries()
                .iter()
                .enumerate()
                .filter(|(_, binding)| binding.action.name() == entry.action)
                .map(|(index, _)| index)
                .collect();
            if let Some(&index) = positions.get(which) {
                keys.set_chord(index, chord);
            }
        }
        keys
    }
}

/// Config file: `%APPDATA%/ftty/settings.toml` on Windows,
/// `$XDG_CONFIG_HOME/ftty/settings.toml` (or `~/.config`) elsewhere.
fn path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings.toml"))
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

/// What one view last synced with the file. Only the keys that changed since
/// then are written, so two views do not overwrite each other's settings.
#[derive(Default)]
pub(crate) struct Synced(Option<toml::Table>);

/// Reads the settings file. Missing: defaults, or the old file converted once.
/// Broken: moved aside, so nothing is lost, and defaults are used.
pub(crate) fn load(synced: &mut Synced) -> SavedSettings {
    let Some(path) = path() else {
        return SavedSettings::default();
    };
    let settings = match fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<toml::Table>(&text) {
            Ok(table) => from_table(&table).clamped(),
            Err(err) => recover(&path, &err.to_string()),
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if path.with_file_name("settings.txt").exists() {
                migrate_legacy(&path).unwrap_or_default()
            } else {
                SavedSettings::default()
            }
        }
        Err(err) => {
            eprintln!("ftty: settings unreadable, defaults used: {err}");
            SavedSettings::default()
        }
    };
    synced.0 = to_table(&settings).ok();
    settings
}

/// Reads each key on its own: one wrong value falls back to its default
/// instead of discarding the whole file.
fn from_table(table: &toml::Table) -> SavedSettings {
    let mut s = SavedSettings::default();
    take(table, "tabs_position", &mut s.tabs_position);
    take(table, "shell", &mut s.shell);
    take(table, "font", &mut s.font);
    take(table, "text_size", &mut s.text_size);
    take(table, "strip", &mut s.strip);
    take(table, "transparency", &mut s.transparency);
    take(table, "opacity", &mut s.opacity);
    take(table, "blur", &mut s.blur);
    if let Some(value) = table.get("keybinds") {
        match value.clone().try_into::<Vec<keybind_list::Entry>>() {
            Ok(list) => s.keybinds = keybind_list::apply(list),
            Err(err) => eprintln!("ftty: keybinds ignored: {err}"),
        }
    }
    s
}

fn take<T: serde::de::DeserializeOwned>(table: &toml::Table, key: &str, target: &mut T) {
    let Some(value) = table.get(key) else {
        return;
    };
    match value.clone().try_into::<T>() {
        Ok(parsed) => *target = parsed,
        Err(err) => eprintln!("ftty: setting {key} ignored: {err}"),
    }
}

/// A broken file: keeps a copy, recovers every part that still reads, and
/// writes the recovered settings back as a valid file.
fn recover(path: &Path, reason: &str) -> SavedSettings {
    let text = fs::read_to_string(path).unwrap_or_default();
    let (table, dropped) = salvage(&text);
    set_aside(path, reason);
    let settings = from_table(&table).clamped();
    if dropped > 0 {
        eprintln!("ftty: {dropped} part(s) of the settings file could not be recovered");
    }
    // Written in full: the old file is gone, so every value must go back.
    if let Err(err) = save_to(path, &mut Synced::default(), &settings) {
        eprintln!("ftty: recovered settings not written: {err}");
    }
    settings
}

/// Reads what can be read from broken TOML: each `[section]` block that parses
/// on its own, and each top-level line that does. Returns the table and how
/// many parts were dropped.
fn salvage(text: &str) -> (toml::Table, usize) {
    let mut blocks: Vec<String> = vec![String::new()];
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            blocks.push(String::new());
        }
        let last = blocks.last_mut().expect("at least one block");
        last.push_str(line);
        last.push('\n');
    }
    let mut table = toml::Table::new();
    let mut dropped = 0;
    for (index, block) in blocks.iter().enumerate() {
        if let Ok(parsed) = toml::from_str::<toml::Table>(block) {
            merge_salvaged(&mut table, parsed);
        } else if index == 0 {
            // The top level can be recovered line by line.
            for line in block.lines().filter(|line| !line.trim().is_empty()) {
                match toml::from_str::<toml::Table>(line) {
                    Ok(parsed) => merge_salvaged(&mut table, parsed),
                    Err(_) => dropped += 1,
                }
            }
        } else {
            dropped += 1;
        }
    }
    (table, dropped)
}

/// Adds `from` to `into`; arrays of tables (keybinds) are appended, so a
/// repeated section keeps all of its entries.
fn merge_salvaged(into: &mut toml::Table, from: toml::Table) {
    for (key, value) in from {
        match (into.get_mut(&key), value) {
            (Some(toml::Value::Array(existing)), toml::Value::Array(more)) => existing.extend(more),
            (_, value) => {
                into.insert(key, value);
            }
        }
    }
}

/// Moves a broken settings file aside, keeping its content for the user.
fn set_aside(path: &Path, reason: &str) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let aside = path.with_file_name(format!(
        "{}.broken-{stamp}",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    match fs::rename(path, &aside) {
        Ok(()) => eprintln!(
            "ftty: settings file was broken ({reason}); moved to {}",
            aside.display()
        ),
        Err(err) => eprintln!("ftty: settings file broken ({reason}) and not moved: {err}"),
    }
}

/// Converts the old `settings.txt` (key=value) into the TOML file, once.
fn migrate_legacy(path: &Path) -> Option<SavedSettings> {
    let legacy = fs::read_to_string(path.with_file_name("settings.txt")).ok()?;
    let settings = decode_legacy(&legacy).clamped();
    let mut synced = Synced::default();
    if let Err(err) = save_to(path, &mut synced, &settings) {
        eprintln!("ftty: could not migrate settings: {err}");
    }
    Some(settings)
}

/// Writes the keys the view changed since its last sync, merged into the file
/// as it is now, through a temporary file so a crash never leaves it broken.
pub(crate) fn save(synced: &mut Synced, settings: &SavedSettings) -> io::Result<()> {
    match path() {
        Some(path) => save_to(&path, synced, settings),
        None => Ok(()),
    }
}

/// `save` with an explicit file, for tests.
fn save_to(path: &Path, synced: &mut Synced, settings: &SavedSettings) -> io::Result<()> {
    let now = to_table(settings)?;
    let before = synced.0.clone().unwrap_or_default();
    let changed: Vec<(String, toml::Value)> = now
        .iter()
        .filter(|(key, value)| before.get(*key) != Some(*value))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if changed.is_empty() {
        synced.0 = Some(now);
        return Ok(());
    }
    // An unreadable file is not overwritten: that could drop its contents.
    // A broken one is set aside, so the rest of the save can go through.
    let mut disk = match read_table(path) {
        Ok(table) => table,
        Err(err) if err.kind() == io::ErrorKind::InvalidData => {
            set_aside(path, &err.to_string());
            toml::Table::new()
        }
        Err(err) => return Err(err),
    };
    for (key, value) in changed {
        disk.insert(key, value);
    }
    disk.insert(
        "schema_version".into(),
        toml::Value::Integer(SCHEMA_VERSION),
    );
    let text = toml::to_string_pretty(&disk).map_err(io::Error::other)?;
    // Never write a file the loader would reject.
    toml::from_str::<toml::Table>(&text).map_err(io::Error::other)?;
    write_atomic(path, &text)?;
    synced.0 = Some(now);
    Ok(())
}

fn to_table(settings: &SavedSettings) -> io::Result<toml::Table> {
    toml::Table::try_from(settings).map_err(io::Error::other)
}

/// Temporary file next to the target, synced to disk, then renamed over it.
/// On Unix the folder is synced too, so the rename itself survives a crash.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Unique per write: two saves in one process never share a temp file.
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!("{name}.{}.{unique}.tmp", std::process::id()));
    {
        let mut file = fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    // std::fs::rename replaces an existing file on Windows too.
    fs::rename(&temp, path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

/// The file as a table. A missing file is empty; a file that cannot be read
/// or parsed is an error, so it is never overwritten.
fn read_table(path: &Path) -> io::Result<toml::Table> {
    match fs::read_to_string(path) {
        Ok(text) => {
            toml::from_str(&text).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(err) => Err(err),
    }
}

/// Reads the old key=value file. Kept only to convert it once.
fn decode_legacy(contents: &str) -> SavedSettings {
    let mut settings = SavedSettings::default();
    let mut switch = None;
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim_end_matches('\r');
        match key {
            "position" => {
                if let Some(position) = legacy_position(value) {
                    settings.tabs_position = position;
                }
            }
            "shell" => settings.shell = value.to_string(),
            "font" if !value.trim().is_empty() => settings.font = value.to_string(),
            "text_size" => {
                if let Ok(size) = value.parse::<f32>() {
                    settings.text_size = size;
                }
            }
            "strip" => {
                if let Ok(width) = value.parse::<f32>() {
                    settings.strip = width;
                }
            }
            "opacity" => {
                if let Ok(opacity) = value.parse::<f32>() {
                    settings.opacity = opacity;
                }
            }
            "blur" => settings.blur = value.trim() == "true",
            "transparency" => switch = Some(value.trim() == "true"),
            key if key.starts_with("bind.") => {
                if let Some(chord) = Chord::parse(value) {
                    settings.keybinds.set_named(&key["bind.".len()..], chord);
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

fn legacy_position(value: &str) -> Option<TabPosition> {
    match value.trim().to_ascii_lowercase().as_str() {
        "top" => Some(TabPosition::Top),
        "bottom" => Some(TabPosition::Bottom),
        "left" => Some(TabPosition::Left),
        "right" => Some(TabPosition::Right),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ftty-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("settings.toml")
    }

    fn to_text(settings: &SavedSettings) -> String {
        toml::to_string_pretty(&to_table(settings).unwrap()).unwrap()
    }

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
        let text = to_text(&saved);
        assert_eq!(toml::from_str::<SavedSettings>(&text).unwrap(), saved);
    }

    #[::core::prelude::v1::test]
    fn partial_file_takes_defaults_for_missing_keys() {
        let settings: SavedSettings = toml::from_str("font = \"A\"\n").unwrap();
        assert_eq!(settings.font, "A");
        assert_eq!(settings.tabs_position, TabPosition::Top);
        assert_eq!(settings.keybinds, KeyBinds::default());
    }

    #[::core::prelude::v1::test]
    fn a_repeated_action_keeps_both_chords() {
        // Paste has two default chords: both must come back in order.
        let settings: SavedSettings = toml::from_str(
            "[[keybinds]]\naction = \"paste\"\nchord = \"ctrl+alt+v\"\n\n[[keybinds]]\naction = \"paste\"\nchord = \"shift+insert\"\n",
        )
        .unwrap();
        let paste: Vec<String> = settings
            .keybinds
            .entries()
            .iter()
            .filter(|b| b.action.name() == "paste")
            .map(|b| b.chord.to_string())
            .collect();
        assert_eq!(paste.len(), 2);
        assert!(paste[0].contains("Alt"));
        assert!(paste[1].contains("Insert") || paste[1].to_lowercase().contains("insert"));
    }

    #[::core::prelude::v1::test]
    fn two_views_keep_each_others_changes() {
        let path = temp_path("merge");
        let base = SavedSettings::default();
        let mut a = Synced::default();
        save_to(&path, &mut a, &base).unwrap();
        // Both views loaded the same file before either changed anything.
        let mut b = Synced(Some(to_table(&base).unwrap()));
        let mut in_a = base.clone();
        in_a.opacity = 0.5;
        save_to(&path, &mut a, &in_a).unwrap();
        // View b only changes the font; a's opacity must survive.
        let mut in_b = base.clone();
        in_b.font = "Fira Code".into();
        save_to(&path, &mut b, &in_b).unwrap();
        let disk: SavedSettings = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(disk.opacity, 0.5);
        assert_eq!(disk.font, "Fira Code");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[::core::prelude::v1::test]
    fn unknown_keys_survive_a_save() {
        let path = temp_path("unknown");
        write_atomic(&path, "future_key = \"kept\"\nfont = \"A\"\n").unwrap();
        let mut synced = Synced::default();
        let mut settings: SavedSettings =
            toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        settings.blur = true;
        save_to(&path, &mut synced, &settings).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("future_key = \"kept\""));
        assert!(text.contains("blur = true"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[::core::prelude::v1::test]
    fn unchanged_settings_do_not_touch_the_file() {
        let path = temp_path("noop");
        let mut synced = Synced::default();
        let settings = SavedSettings::default();
        save_to(&path, &mut synced, &settings).unwrap();
        write_atomic(&path, "font = \"Other\"\n").unwrap();
        save_to(&path, &mut synced, &settings).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "font = \"Other\"\n");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[::core::prelude::v1::test]
    fn broken_file_is_set_aside_and_saves_go_through() {
        let path = temp_path("broken");
        write_atomic(&path, "[[keybinds\n").unwrap();
        let mut synced = Synced::default();
        let mut settings = SavedSettings::default();
        settings.blur = true;
        save_to(&path, &mut synced, &settings).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("blur = true"));
        let kept = fs::read_dir(path.parent().unwrap()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".broken-")
        });
        assert!(kept);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[::core::prelude::v1::test]
    fn salvage_keeps_what_reads_and_drops_the_rest() {
        let text = "font = \"A\"\nblur = [oops\nstrip = 120.0\n\n\
            [[keybinds]]\naction = \"new_tab\"\nchord = \"Ctrl+Y\"\n\n\
            [[keybinds\naction = \"zoom\"\n";
        let (table, dropped) = salvage(text);
        let settings = from_table(&table);
        assert_eq!(settings.font, "A");
        assert_eq!(settings.strip, 120.);
        assert!(!settings.blur);
        assert!(dropped >= 2);
        assert!(
            settings
                .keybinds
                .entries()
                .iter()
                .any(|b| b.action.name() == "new_tab" && b.chord.to_string().contains('Y'))
        );
    }

    #[::core::prelude::v1::test]
    fn one_wrong_value_does_not_discard_the_rest() {
        let table: toml::Table = toml::from_str("blur = \"yes\"\nfont = \"A\"\n").unwrap();
        let settings = from_table(&table);
        assert_eq!(settings.font, "A");
        assert!(!settings.blur);
    }

    #[::core::prelude::v1::test]
    fn invalid_chord_keeps_the_default() {
        let table: toml::Table =
            toml::from_str("[[keybinds]]\naction = \"new_tab\"\nchord = \"nonsense++\"\n").unwrap();
        assert_eq!(from_table(&table).keybinds, KeyBinds::default());
    }

    #[::core::prelude::v1::test]
    fn written_floats_have_two_decimals() {
        let mut settings = SavedSettings::default();
        settings.opacity = 0.7;
        let text = toml::to_string_pretty(&to_table(&settings).unwrap()).unwrap();
        assert!(text.contains("opacity = 0.7\n"), "{text}");
    }

    #[::core::prelude::v1::test]
    fn atomic_write_replaces_the_file_and_leaves_no_temp() {
        let path = temp_path("atomic");
        write_atomic(&path, "font = \"A\"\n").unwrap();
        write_atomic(&path, "font = \"B\"\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "font = \"B\"\n");
        let leftovers = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[::core::prelude::v1::test]
    fn legacy_file_is_read() {
        let settings = decode_legacy("position=Left\nfont=A\nbind.new_tab=ctrl+y\nopacity=0.7\n");
        assert_eq!(settings.tabs_position, TabPosition::Left);
        assert_eq!(settings.font, "A");
        assert_eq!(settings.opacity, 0.7);
        assert!(settings.transparency);
    }
}
