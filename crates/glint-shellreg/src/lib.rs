//! Per-user registration of Glint as a Windows image viewer ("Open with" and Default Apps). No admin needed.

use glint_core::{GlintError, Result, APP_NAME, SUPPORTED_EXTENSIONS};
use std::path::Path;

const PROG_ID: &str = "Glint.Image";
const PROG_ID_KEY: &str = r"Software\Classes\Glint.Image";
const APPLICATION_KEY: &str = r"Software\Classes\Applications\glint.exe";
const VENDOR_KEY: &str = r"Software\Glint";
const CAPABILITIES_KEY: &str = r"Software\Glint\Capabilities";
const REGISTERED_APPS_KEY: &str = r"Software\RegisteredApplications";

/// One string value under `HKEY_CURRENT_USER`; an empty `name` is the key's `(Default)` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegEntry {
    pub key: String,
    pub name: String,
    pub value: String,
}

/// Everything `register` writes for the given executable.
pub fn plan(exe: &Path) -> Vec<RegEntry> {
    let exe = shell_path(&exe.to_string_lossy());
    let command = format!(r#""{exe}" "%1""#);
    let mut entries = Vec::with_capacity(9 + SUPPORTED_EXTENSIONS.len() * 3);
    let mut add = |key: String, name: &str, value: &str| {
        entries.push(RegEntry { key, name: name.into(), value: value.into() });
    };

    add(PROG_ID_KEY.into(), "", "Image");
    add(PROG_ID_KEY.into(), "FriendlyTypeName", "Image");
    add(format!(r"{PROG_ID_KEY}\DefaultIcon"), "", &format!(r#""{exe}",0"#));
    add(format!(r"{PROG_ID_KEY}\shell\open\command"), "", &command);

    add(APPLICATION_KEY.into(), "FriendlyAppName", APP_NAME);
    add(format!(r"{APPLICATION_KEY}\shell\open\command"), "", &command);

    add(CAPABILITIES_KEY.into(), "ApplicationName", APP_NAME);
    add(CAPABILITIES_KEY.into(), "ApplicationDescription", "Fast, lightweight photo viewer");

    for ext in SUPPORTED_EXTENSIONS {
        let dotted = format!(".{ext}");
        add(format!(r"{APPLICATION_KEY}\SupportedTypes"), &dotted, "");
        add(format!(r"{CAPABILITIES_KEY}\FileAssociations"), &dotted, PROG_ID);
        add(open_with_key(ext), PROG_ID, "");
    }

    add(REGISTERED_APPS_KEY.into(), APP_NAME, CAPABILITIES_KEY);
    entries
}

/// Keys that belong to Glint alone; `unregister` deletes them recursively.
pub fn owned_keys() -> Vec<String> {
    [PROG_ID_KEY, APPLICATION_KEY, VENDOR_KEY].map(String::from).to_vec()
}

/// Write the registration for `exe`, which must be an absolute path, and tell Explorer about it.
pub fn register(exe: &Path) -> Result<()> {
    if !exe.is_absolute() {
        return Err(GlintError::invalid(format!("executable path must be absolute: {}", exe.display())));
    }
    if exe.to_str().is_none() {
        return Err(GlintError::invalid(format!("executable path is not valid Unicode: {}", exe.display())));
    }
    platform::register(&plan(exe))
}

/// Remove everything `register` wrote, leaving keys shared with other programs in place.
pub fn unregister() -> Result<()> {
    platform::unregister()
}

/// True when Glint is registered for the current user and the registered executable is still there.
pub fn is_registered() -> bool {
    platform::is_registered()
}

/// Open the Default Apps page of Windows Settings.
pub fn open_default_apps_settings() -> Result<()> {
    platform::open_default_apps_settings()
}

fn open_with_key(ext: &str) -> String {
    format!(r"Software\Classes\.{ext}\OpenWithProgids")
}

/// `(key, value name)` pairs Glint adds to keys it shares with other programs.
#[cfg(any(windows, test))]
fn shared_values() -> Vec<(String, &'static str)> {
    SUPPORTED_EXTENSIONS
        .iter()
        .map(|ext| (open_with_key(ext), PROG_ID))
        .chain([(REGISTERED_APPS_KEY.to_string(), APP_NAME)])
        .collect()
}

/// The executable of a `"<exe>" "%1"` command line.
#[cfg(any(windows, test))]
fn command_exe(command: &str) -> Option<&Path> {
    command.strip_prefix('"')?.split_once('"').map(|(exe, _)| Path::new(exe))
}

/// Drop the `\\?\` prefix that `canonicalize` adds, which shell command lines do not handle well.
fn shell_path(path: &str) -> String {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => path.to_string(),
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::io::{self, ErrorKind};
    use std::ptr::{null, null_mut};
    use windows_sys::core::w;
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    use winreg::RegKey;

    pub fn register(entries: &[RegEntry]) -> Result<()> {
        let result = write(entries);
        notify_shell();
        Ok(result?)
    }

    fn write(entries: &[RegEntry]) -> io::Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for e in entries {
            let (key, _) = hkcu.create_subkey_with_flags(&e.key, KEY_SET_VALUE)?;
            key.set_value(&e.name, &e.value)?;
        }
        Ok(())
    }

    /// Removes as much as possible, then reports the first failure.
    pub fn unregister() -> Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let mut result = Ok(());
        for (key, name) in shared_values() {
            let removed = hkcu.open_subkey_with_flags(&key, KEY_SET_VALUE).and_then(|k| k.delete_value(name));
            result = result.and(ignore_missing(removed));
        }
        for key in owned_keys() {
            result = result.and(ignore_missing(hkcu.delete_subkey_all(&key)));
        }
        notify_shell();
        Ok(result?)
    }

    fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
        match result {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    pub fn is_registered() -> bool {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let capabilities =
            hkcu.open_subkey(REGISTERED_APPS_KEY).and_then(|k| k.get_value::<String, _>(APP_NAME));
        let command = hkcu
            .open_subkey(format!(r"{PROG_ID_KEY}\shell\open\command"))
            .and_then(|k| k.get_value::<String, _>(""));
        capabilities.is_ok_and(|v| v == CAPABILITIES_KEY)
            && command.is_ok_and(|c| {
                // An unreachable share would stall the caller, so network paths are trusted.
                command_exe(&c).is_some_and(|exe| c.starts_with(r#""\\"#) || exe.is_file())
            })
    }

    pub fn open_default_apps_settings() -> Result<()> {
        // SAFETY: both strings are static and NUL-terminated; every other pointer may be null. ShellExecuteW may
        // hand over to COM; only a successful CoInitializeEx is balanced.
        let code = unsafe {
            let com = CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) >= 0;
            let code =
                ShellExecuteW(null_mut(), w!("open"), w!("ms-settings:defaultapps"), null(), null(), SW_SHOWNORMAL);
            if com {
                CoUninitialize();
            }
            code
        } as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(GlintError::other(format!("could not open Windows Settings (code {code})")))
        }
    }

    fn notify_shell() {
        // SAFETY: SHCNE_ASSOCCHANGED takes no items, so both pointers must be null.
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()) }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    fn unsupported() -> Result<()> {
        Err(GlintError::unsupported("file associations are only available on Windows"))
    }

    pub fn register(_entries: &[RegEntry]) -> Result<()> {
        unsupported()
    }

    pub fn unregister() -> Result<()> {
        unsupported()
    }

    pub fn is_registered() -> bool {
        false
    }

    pub fn open_default_apps_settings() -> Result<()> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const EXE: &str = r"C:\Program Files\Glint\glint.exe";

    fn value(entries: &[RegEntry], key: &str, name: &str) -> Option<String> {
        entries.iter().find(|e| e.key == key && e.name == name).map(|e| e.value.clone())
    }

    #[test]
    fn commands_and_icon_quote_the_exe() {
        let p = plan(Path::new(EXE));
        let command = Some(r#""C:\Program Files\Glint\glint.exe" "%1""#.to_string());
        assert_eq!(value(&p, r"Software\Classes\Glint.Image\shell\open\command", ""), command);
        assert_eq!(value(&p, r"Software\Classes\Applications\glint.exe\shell\open\command", ""), command);
        assert_eq!(
            value(&p, r"Software\Classes\Glint.Image\DefaultIcon", "").as_deref(),
            Some(r#""C:\Program Files\Glint\glint.exe",0"#)
        );
    }

    #[test]
    fn command_line_gives_back_the_exe() {
        let command = value(&plan(Path::new(EXE)), r"Software\Classes\Glint.Image\shell\open\command", "").unwrap();
        assert_eq!(command_exe(&command), Some(Path::new(EXE)));
        assert_eq!(command_exe("glint.exe %1"), None);
        assert_eq!(command_exe(""), None);
    }

    #[test]
    fn verbatim_prefix_is_removed() {
        assert_eq!(shell_path(r"\\?\C:\a b\glint.exe"), r"C:\a b\glint.exe");
        assert_eq!(shell_path(r"\\?\UNC\nas\apps\glint.exe"), r"\\nas\apps\glint.exe");
        assert_eq!(shell_path(r"\\?\Volume{1}\glint.exe"), r"\\?\Volume{1}\glint.exe");
        assert_eq!(shell_path(EXE), EXE);
    }

    #[test]
    fn every_extension_is_listed_once_everywhere() {
        let p = plan(Path::new(EXE));
        let count = |key: &str, name: &str, value: &str| {
            p.iter().filter(|e| e.key == key && e.name == name && e.value == value).count()
        };
        for ext in SUPPORTED_EXTENSIONS {
            let dotted = format!(".{ext}");
            assert_eq!(count(r"Software\Classes\Applications\glint.exe\SupportedTypes", &dotted, ""), 1);
            assert_eq!(count(r"Software\Glint\Capabilities\FileAssociations", &dotted, "Glint.Image"), 1);
            assert_eq!(count(&format!(r"Software\Classes\.{ext}\OpenWithProgids"), "Glint.Image", ""), 1);
        }
        for suffix in ["SupportedTypes", "FileAssociations", "OpenWithProgids"] {
            assert_eq!(p.iter().filter(|e| e.key.ends_with(suffix)).count(), SUPPORTED_EXTENSIONS.len());
        }
    }

    #[test]
    fn default_apps_entry_points_at_capabilities() {
        let p = plan(Path::new(EXE));
        let target = value(&p, r"Software\RegisteredApplications", "Glint").unwrap();
        assert_eq!(target, r"Software\Glint\Capabilities");
        assert_eq!(value(&p, &target, "ApplicationName").as_deref(), Some("Glint"));
        assert!(value(&p, &target, "ApplicationDescription").is_some_and(|d| !d.is_empty()));
    }

    #[test]
    fn no_duplicate_values() {
        let p = plan(Path::new(EXE));
        let unique: HashSet<_> = p.iter().map(|e| (e.key.to_lowercase(), e.name.to_lowercase())).collect();
        assert_eq!(unique.len(), p.len());
    }

    #[test]
    fn never_overrides_an_extension_default() {
        assert!(plan(Path::new(EXE))
            .iter()
            .filter(|e| e.key.starts_with(r"Software\Classes\."))
            .all(|e| e.key.ends_with(r"\OpenWithProgids") && e.name == PROG_ID));
    }

    #[test]
    fn owned_keys_exclude_shared_keys() {
        let owned = owned_keys();
        assert!(owned.iter().all(|k| !k.starts_with(r"Software\Classes\.") && !k.contains("RegisteredApplications")));
        for shared in ["Software", r"Software\Classes", r"Software\Classes\Applications"] {
            assert!(!owned.iter().any(|k| k == shared));
        }
    }

    #[test]
    fn unregister_covers_exactly_what_register_writes() {
        let owned = owned_keys();
        let is_owned = |key: &str| owned.iter().any(|o| key == o || key.starts_with(&format!(r"{o}\")));
        let shared: HashSet<(String, String)> =
            shared_values().into_iter().map(|(k, n)| (k, n.to_string())).collect();
        let written: HashSet<(String, String)> =
            plan(Path::new(EXE)).into_iter().filter(|e| !is_owned(&e.key)).map(|e| (e.key, e.name)).collect();
        assert_eq!(written, shared);
    }

    #[test]
    fn relative_exe_is_rejected() {
        for exe in ["", "glint.exe", "bin/glint.exe"] {
            assert!(matches!(register(Path::new(exe)), Err(GlintError::Invalid(_))));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn other_platforms_are_unsupported() {
        assert!(matches!(register(Path::new("/opt/glint")), Err(GlintError::Unsupported(_))));
        assert!(matches!(unregister(), Err(GlintError::Unsupported(_))));
        assert!(matches!(open_default_apps_settings(), Err(GlintError::Unsupported(_))));
        assert!(!is_registered());
    }
}
