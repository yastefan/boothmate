//! Mapping presets: the mappings of one controller saved under a name in `presets/`, to load
//! onto the same or another controller later (or to ship ready-made ones).

use super::mapping::{ColorLed, Mapping};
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
}

/// A preset in the list of the web UI.
#[derive(Debug, Clone, Serialize)]
pub struct PresetInfo {
    pub file: String,
    pub name: String,
    pub device: String,
    pub count: usize,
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
    let Ok(entries) = std::fs::read_dir(dir(data)) else {
        return vec![];
    };
    let mut out: Vec<PresetInfo> = entries
        .flatten()
        .filter_map(|e| {
            let file = e.file_name().to_string_lossy().to_string();
            let p = read(data, &file).ok()?;
            Some(PresetInfo {
                file,
                name: p.name,
                device: p.device,
                count: p.mapping.len(),
            })
        })
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

pub fn read(data: &Path, file: &str) -> Result<PresetFile, String> {
    let path = path(data, file)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
    toml::from_str(&text).map_err(|e| format!("{file}: {e}"))
}

/// Saves the mappings and colour table of `device` as preset `name`; returns the file name.
pub fn save(
    data: &Path,
    name: &str,
    device: &str,
    all: &[Mapping],
    colors: &[ColorLed],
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
    std::fs::remove_file(path(data, file)?).map_err(|e| format!("{file}: {e}"))
}

/// Puts the preset's mappings onto `device`. `replace` removes the device's other mappings
/// first; otherwise a preset mapping replaces only a mapping of the same control.
/// Returns how many mappings were loaded.
pub fn apply(preset: &PresetFile, device: &str, replace: bool, all: &mut Vec<Mapping>) -> usize {
    if replace {
        all.retain(|m| m.device != device);
    }
    for m in &preset.mapping {
        all.retain(|x| !(x.device == device && x.control == m.control));
        all.push(Mapping {
            device: device.into(),
            ..m.clone()
        });
    }
    preset.mapping.len()
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let file = save(&data, "Club A", "apc", &all, &[]).unwrap();
        let list = list(&data);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].name.as_str(), list[0].count), ("Club A", 2));
        let p = read(&data, &file).unwrap();
        assert_eq!(p.mapping[0].led.on, Some(5));

        // Onto another controller, keeping its other mappings.
        let mut mine = vec![m("twister", "Pad 1", 401), m("twister", "Pad 9", 409)];
        assert_eq!(apply(&p, "twister", false, &mut mine), 2);
        assert_eq!(mine.len(), 3);
        assert!(mine.iter().any(|x| x.control == "Pad 9"));
        assert!(mine.iter().any(|x| x.control == "Pad 1" && x.exec == 101));
        // Replace drops the rest.
        assert_eq!(apply(&p, "twister", true, &mut mine), 2);
        assert_eq!(mine.len(), 2);

        delete(&data, &file).unwrap();
        assert!(super::list(&data).is_empty());
        assert!(save(&data, "x", "nobody", &all, &[]).is_err());
        let _ = std::fs::remove_dir_all(&data);
    }
}
