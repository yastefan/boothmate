//! Mapping presets: the mappings of one controller saved under a name in `presets/`, to load
//! onto the same or another controller later. Built-in presets (the repository's `presets/`
//! folder) are compiled into Boothmate; they cannot be deleted, and a file of the same name in
//! the data folder is listed next to them.

use super::mapping::{ColorLed, DeviceKeys, Mapping};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PresetFile {
    pub name: String,
    /// Device profile id or port name the preset was made with (shown, not enforced).
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub mapping: Vec<Mapping>,
    /// The controller's colour table (LED values by executor colour).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<ColorLed>,
    /// The controller's grandMA3 keys setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<DeviceKeys>,
}

/// A preset in the list of the web UI.
#[derive(Debug, Clone, Serialize)]
pub struct PresetInfo {
    pub file: String,
    pub name: String,
    pub device: String,
    pub count: usize,
    /// The executors the preset maps to, sorted, each once (the first is where loading starts
    /// by default).
    pub execs: Vec<u32>,
    /// Shipped with Boothmate (file `builtin/<name>.toml`), read-only.
    pub builtin: bool,
}

/// Prefix of built-in preset file names.
pub const BUILTIN: &str = "builtin/";

/// Presets shipped with Boothmate: file name and text.
const BUILTINS: &[(&str, &str)] = &[
    (
        "midicraft-mix.toml",
        include_str!("../../presets/midicraft-mix.toml"),
    ),
    (
        "midifighter-spectra.toml",
        include_str!("../../presets/midifighter-spectra.toml"),
    ),
];

fn builtin(file: &str) -> Option<&'static str> {
    let name = file.strip_prefix(BUILTIN)?;
    BUILTINS.iter().find(|(f, _)| *f == name).map(|(_, t)| *t)
}

pub fn dir(data: &Path) -> PathBuf {
    data.join("presets")
}

/// File name for a preset name: letters, digits and dashes.
pub fn file_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "preset.toml".into()
    } else {
        format!("{out}.toml")
    }
}

/// Only plain file names inside `presets/`.
fn path(data: &Path, file: &str) -> Result<PathBuf, String> {
    if file.is_empty()
        || file.contains(['/', '\\'])
        || file.starts_with('.')
        || !file.ends_with(".toml")
    {
        return Err(format!("not a preset file: {file}"));
    }
    Ok(dir(data).join(file))
}

pub fn list(data: &Path) -> Vec<PresetInfo> {
    let files = std::fs::read_dir(dir(data))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .chain(BUILTINS.iter().map(|(f, _)| format!("{BUILTIN}{f}")));
    let mut out: Vec<PresetInfo> = files
        .filter_map(|file| {
            let p = read(data, &file).ok()?;
            Some(PresetInfo {
                builtin: file.starts_with(BUILTIN),
                file,
                name: p.name,
                device: p.device,
                count: p.mapping.len(),
                execs: {
                    let mut e: Vec<u32> = p.mapping.iter().map(|m| m.exec).collect();
                    e.sort_unstable();
                    e.dedup();
                    e
                },
            })
        })
        .collect();
    out.sort_by_key(|p| (p.name.to_lowercase(), p.builtin));
    out
}

/// The text of a preset file (for export).
pub fn text(data: &Path, file: &str) -> Result<String, String> {
    if let Some(t) = builtin(file) {
        return Ok(t.to_string());
    }
    let path = path(data, file)?;
    std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))
}

/// Saves an imported preset file under a free name; returns the file name.
pub fn import(data: &Path, name_hint: &str, text: &str) -> Result<String, String> {
    let p: PresetFile = toml::from_str(text).map_err(|e| format!("not a preset: {e}"))?;
    if p.mapping.is_empty() {
        return Err("the preset has no mappings".into());
    }
    let base = file_name(if p.name.trim().is_empty() {
        name_hint.trim_end_matches(".toml")
    } else {
        &p.name
    });
    let stem = base.trim_end_matches(".toml").to_string();
    std::fs::create_dir_all(dir(data)).map_err(|e| e.to_string())?;
    let mut file = base;
    let mut n = 2;
    while dir(data).join(&file).exists() {
        file = format!("{stem}-{n}.toml");
        n += 1;
    }
    let path = path(data, &file)?;
    std::fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(file)
}

pub fn read(data: &Path, file: &str) -> Result<PresetFile, String> {
    if let Some(t) = builtin(file) {
        return toml::from_str(t).map_err(|e| format!("{file}: {e}"));
    }
    let path = path(data, file)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
    toml::from_str(&text).map_err(|e| format!("{file}: {e}"))
}

/// Saves the mappings, colour table and grandMA3 keys setting of `device` as preset `name`;
/// returns the file name.
pub fn save(
    data: &Path,
    name: &str,
    device: &str,
    all: &[Mapping],
    colors: &[ColorLed],
    keys: Option<DeviceKeys>,
) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("give the preset a name".into());
    }
    let mapping: Vec<Mapping> = all.iter().filter(|m| m.device == device).cloned().collect();
    if mapping.is_empty() {
        return Err(format!("{device} has no mappings"));
    }
    let file = file_name(name);
    let preset = PresetFile {
        name: name.into(),
        device: device.into(),
        mapping,
        colors: colors.to_vec(),
        keys,
    };
    let text = toml::to_string(&preset).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir(data)).map_err(|e| e.to_string())?;
    let path = path(data, &file)?;
    std::fs::write(
        &path,
        format!("# Boothmate mapping preset, written by Boothmate.\n\n{text}"),
    )
    .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(file)
}

pub fn delete(data: &Path, file: &str) -> Result<(), String> {
    if file.starts_with(BUILTIN) {
        return Err("built-in presets cannot be deleted".into());
    }
    std::fs::remove_file(path(data, file)?).map_err(|e| format!("{file}: {e}"))
}

/// Puts the preset's mappings onto `device`. `replace` removes the device's other mappings
/// first; otherwise a preset mapping replaces only a mapping of the same control. `start` moves
/// the preset's mappings so its lowest executor lands there (the preset file stays as it is).
/// Returns how many mappings were loaded.
pub fn apply(
    preset: &PresetFile,
    device: &str,
    replace: bool,
    start: Option<u32>,
    all: &mut Vec<Mapping>,
) -> Result<usize, String> {
    let mut mapping = preset.mapping.clone();
    if let Some(s) = start {
        super::mapping::move_to(mapping.iter_mut(), s)?;
    }
    if replace {
        all.retain(|m| m.device != device);
    }
    let n = mapping.len();
    for m in mapping {
        all.retain(|x| !(x.device == device && x.control == m.control));
        all.push(Mapping {
            device: device.into(),
            ..m
        });
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_presets_parse_and_stay() {
        let data = std::env::temp_dir().join(format!("bm-builtin-{}", std::process::id()));
        let shown = list(&data);
        for (f, _) in BUILTINS {
            let file = format!("{BUILTIN}{f}");
            let p = read(&data, &file).unwrap();
            assert!(!p.mapping.is_empty(), "{f}");
            assert!(shown.iter().any(|i| i.file == file && i.builtin));
            assert!(delete(&data, &file).is_err());
        }
        let mw = read(&data, "builtin/midicraft-mix.toml").unwrap();
        assert_eq!(mw.name, "Midicraft Mix");
        assert_eq!(
            shown
                .iter()
                .find(|i| i.name == "Midicraft Mix")
                .unwrap()
                .execs[..6],
            [101, 102, 103, 104, 105, 201]
        );
        assert!(!mw.colors.is_empty());
        assert!(mw
            .colors
            .iter()
            .any(|c| c.color == crate::midi::mapping::NO_COLOR));
        assert_eq!(mw.keys.as_ref().and_then(|k| k.led), Some(31));
        // Import: a free name next to an existing one.
        let t = text(&data, "builtin/midicraft-mix.toml").unwrap();
        assert_eq!(import(&data, "x.toml", &t).unwrap(), "midicraft-mix.toml");
        assert_eq!(import(&data, "x.toml", &t).unwrap(), "midicraft-mix-2.toml");
        assert!(import(&data, "x.toml", "nonsense = [").is_err());
        assert_eq!(list(&data).len(), BUILTINS.len() + 2);
        let _ = std::fs::remove_dir_all(&data);
    }
    use crate::midi::device::{Kind, Relative};
    use crate::midi::mapping::LedValues;
    use crate::midi::msg::{Addr, MsgType};

    fn m(device: &str, control: &str, exec: u32) -> Mapping {
        Mapping {
            device: device.into(),
            control: control.into(),
            kind: Kind::Button,
            midi: Addr {
                ty: MsgType::Note,
                channel: 1,
                number: 1,
            },
            relative: Relative::default(),
            exec,
            page: None,
            led: LedValues {
                on: Some(5),
                ..Default::default()
            },
            pickup: false,
            color_led: false,
            mode: Default::default(),
            feedback: Default::default(),
        }
    }

    #[test]
    fn file_names() {
        assert_eq!(
            file_name("Midi Fighter Twister / Club A"),
            "midi-fighter-twister-club-a.toml"
        );
        assert_eq!(file_name("  ../.. "), "preset.toml");
        assert!(path(Path::new("."), "../x.toml").is_err());
        assert!(path(Path::new("."), "a.toml").is_ok());
    }

    #[test]
    fn save_list_load() {
        let data = std::env::temp_dir().join(format!("boothmate-preset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let all = vec![
            m("apc", "Pad 1", 101),
            m("apc", "Pad 2", 102),
            m("other", "Pad 1", 201),
        ];
        let file = save(&data, "Club A", "apc", &all, &[], None).unwrap();
        let list: Vec<_> = list(&data).into_iter().filter(|p| !p.builtin).collect();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].name.as_str(), list[0].count), ("Club A", 2));
        let p = read(&data, &file).unwrap();
        assert_eq!(p.mapping[0].led.on, Some(5));

        // Onto another controller, keeping its other mappings.
        let mut mine = vec![m("twister", "Pad 1", 401), m("twister", "Pad 9", 409)];
        assert_eq!(apply(&p, "twister", false, None, &mut mine), Ok(2));
        assert_eq!(mine.len(), 3);
        assert!(mine.iter().any(|x| x.control == "Pad 9"));
        assert!(mine.iter().any(|x| x.control == "Pad 1" && x.exec == 101));
        // Replace drops the rest.
        assert_eq!(apply(&p, "twister", true, None, &mut mine), Ok(2));
        assert_eq!(mine.len(), 2);
        // Another start executor: the distances stay, the preset itself does not change.
        assert_eq!(apply(&p, "twister", true, Some(301), &mut mine), Ok(2));
        let mut execs: Vec<u32> = mine.iter().map(|x| x.exec).collect();
        execs.sort();
        assert_eq!(execs, [301, 302]);
        assert_eq!(p.mapping[0].exec, 101);
        assert!(apply(&p, "twister", true, Some(0), &mut mine).is_err());
        assert_eq!(mine.len(), 2);

        delete(&data, &file).unwrap();
        assert!(super::list(&data).iter().all(|p| p.builtin));
        assert!(save(&data, "x", "nobody", &all, &[], None).is_err());
        let _ = std::fs::remove_dir_all(&data);
    }
}
