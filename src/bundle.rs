//! Where the Boothmate binary lives.
//!
//! On macOS Boothmate ships as `Boothmate.app`; the binary sits in `Boothmate.app/Contents/MacOS`
//! and the data folder is the folder that holds the app. An unsigned app that still carries the
//! quarantine flag is started by macOS from a random read-only copy (App Translocation); then
//! the original location is asked from the Security framework.

use std::path::{Path, PathBuf};

/// The running binary, at its original place (not a translocated copy).
pub fn exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    if let Some((app, rest)) = split_app(&exe) {
        if let Some(orig) = translocation::original(app) {
            return Ok(orig.join(rest));
        }
    }
    Ok(exe)
}

/// The folder next to the binary, or next to `Boothmate.app` on macOS.
pub fn exe_dir() -> Option<PathBuf> {
    let exe = exe().ok()?;
    if let Some((app, _)) = split_app(&exe) {
        return app.parent().map(Path::to_path_buf);
    }
    exe.parent().map(Path::to_path_buf)
}

/// Splits `.../X.app/Contents/MacOS/bin` into the app and the path inside it.
fn split_app(exe: &Path) -> Option<(&Path, &Path)> {
    let macos = exe.parent()?;
    if !macos.ends_with("Contents/MacOS") {
        return None;
    }
    let app = macos.parent()?.parent()?;
    if app.extension()? != "app" {
        return None;
    }
    Some((app, exe.strip_prefix(app).ok()?))
}

#[cfg(target_os = "macos")]
mod translocation {
    use std::ffi::{c_char, c_void, CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    type CFUrl = *const c_void;
    type CreateOriginal = unsafe extern "C" fn(CFUrl, *mut *const c_void) -> CFUrl;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: *const c_void,
            buf: *const u8,
            len: isize,
            is_dir: u8,
        ) -> CFUrl;
        fn CFURLGetFileSystemRepresentation(
            url: CFUrl,
            resolve: u8,
            buf: *mut u8,
            max: isize,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    extern "C" {
        fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    const RTLD_LAZY: i32 = 1;
    const SECURITY: &CStr = c"/System/Library/Frameworks/Security.framework/Security";
    const SYMBOL: &CStr = c"SecTranslocateCreateOriginalPathForURL";

    /// The original path of a translocated app, None when it is not translocated.
    pub fn original(app: &Path) -> Option<PathBuf> {
        // Translocated apps run from .../AppTranslocation/<uuid>/d/X.app.
        if !app
            .components()
            .any(|c| c.as_os_str() == "AppTranslocation")
        {
            return None;
        }
        // Looked up at run time: the function is not in the public SDK headers.
        unsafe {
            let lib = dlopen(SECURITY.as_ptr(), RTLD_LAZY);
            if lib.is_null() {
                return None;
            }
            let f = dlsym(lib, SYMBOL.as_ptr());
            if f.is_null() {
                return None;
            }
            let create: CreateOriginal = std::mem::transmute(f);
            let bytes = app.as_os_str().as_bytes();
            let url = CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                1,
            );
            if url.is_null() {
                return None;
            }
            let orig = create(url, std::ptr::null_mut());
            CFRelease(url);
            if orig.is_null() {
                return None;
            }
            let mut buf = vec![0u8; 4096];
            let ok =
                CFURLGetFileSystemRepresentation(orig, 1, buf.as_mut_ptr(), buf.len() as isize);
            CFRelease(orig);
            if ok == 0 {
                return None;
            }
            let s = CStr::from_bytes_until_nul(&buf).ok()?;
            Some(PathBuf::from(OsStr::from_bytes(s.to_bytes())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_app_bundle() {
        let exe = Path::new("/Volumes/STICK/Boothmate/Boothmate.app/Contents/MacOS/boothmate-mac");
        let (app, rest) = split_app(exe).unwrap();
        assert_eq!(app, Path::new("/Volumes/STICK/Boothmate/Boothmate.app"));
        assert_eq!(rest, Path::new("Contents/MacOS/boothmate-mac"));
        assert!(split_app(Path::new("/Volumes/STICK/Boothmate/boothmate-mac")).is_none());
        assert!(split_app(Path::new("/x/Contents/MacOS/boothmate-mac")).is_none());
    }
}
