//! Start Boothmate at login, in the background (tray or menu bar icon only).
//!
//! macOS: a LaunchAgent in ~/Library/LaunchAgents. Windows: a value under
//! HKCU\Software\Microsoft\Windows\CurrentVersion\Run. Both point at the running binary and
//! its data folder, so a portable copy (e.g. on a USB stick) starts only when it is there.

use std::path::Path;

/// Flag that starts Boothmate with the window hidden.
pub const BACKGROUND_FLAG: &str = "--background";

/// The command line that the login item runs.
fn command(dir: &Path) -> Result<Vec<String>, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find Boothmate binary: {e}"))?;
    Ok(vec![
        exe.display().to_string(),
        "--dir".into(),
        dir.display().to_string(),
        BACKGROUND_FLAG.into(),
    ])
}

/// True when the login item exists and starts this copy of Boothmate.
pub fn is_enabled(dir: &Path) -> bool {
    match (command(dir), sys::read()) {
        (Ok(cmd), Some(current)) => current == sys::encode(&cmd),
        _ => false,
    }
}

/// Adds or removes the login item.
pub fn set(dir: &Path, on: bool) -> Result<(), String> {
    if on {
        sys::write(&sys::encode(&command(dir)?))
    } else {
        sys::remove()
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use std::path::PathBuf;

    const LABEL: &str = "io.github.yastefan.boothmate";

    fn path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        )
    }

    fn esc(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    /// The LaunchAgent plist. RunAtLoad starts it at login; writing the file does not start it
    /// now (no `launchctl load`), so there is no second copy.
    pub fn encode(cmd: &[String]) -> String {
        let args: String = cmd
            .iter()
            .map(|a| format!("\t\t<string>{}</string>\n", esc(a)))
            .collect();
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n\
             \t<key>Label</key>\n\t<string>{LABEL}</string>\n\
             \t<key>ProgramArguments</key>\n\t<array>\n{args}\t</array>\n\
             \t<key>RunAtLoad</key>\n\t<true/>\n\
             \t<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>\n\
             \t<key>ProcessType</key>\n\t<string>Interactive</string>\n\
             </dict>\n</plist>\n"
        )
    }

    pub fn read() -> Option<String> {
        std::fs::read_to_string(path()?).ok()
    }

    pub fn write(text: &str) -> Result<(), String> {
        let p = path().ok_or("HOME is not set")?;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))
    }

    pub fn remove() -> Result<(), String> {
        let Some(p) = path() else { return Ok(()) };
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", p.display()))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "Boothmate";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// One command line, every argument quoted (paths may contain spaces).
    pub fn encode(cmd: &[String]) -> String {
        cmd.iter()
            .map(|a| {
                if a.starts_with("--") {
                    a.clone()
                } else {
                    format!("\"{a}\"")
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn read() -> Option<String> {
        let (key, value) = (wide(KEY), wide(VALUE));
        let mut buf = vec![0u16; 2048];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: valid NUL-terminated strings and a buffer of `len` bytes.
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(len as usize / 2);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        Some(String::from_utf16_lossy(&buf))
    }

    pub fn write(text: &str) -> Result<(), String> {
        let (key, value, data) = (wide(KEY), wide(VALUE), wide(text));
        // SAFETY: valid NUL-terminated strings; the size covers `data` in bytes.
        let r = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        if r == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("cannot write the Run registry key (error {r})"))
        }
    }

    pub fn remove() -> Result<(), String> {
        let (key, value) = (wide(KEY), wide(VALUE));
        // SAFETY: valid NUL-terminated strings.
        let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        // 2 = ERROR_FILE_NOT_FOUND: nothing to remove.
        if r == ERROR_SUCCESS || r == 2 {
            Ok(())
        } else {
            Err(format!("cannot remove the Run registry key (error {r})"))
        }
    }
}
