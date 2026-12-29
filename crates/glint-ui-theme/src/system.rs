use glint_core::ThemeMode;

/// Whether `mode` resolves to the dark theme; `System` falls back to dark when Windows does not say.
pub fn is_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => system_prefers_dark().unwrap_or(true),
    }
}

/// The Windows "app mode" preference, `None` when unknown.
#[cfg(windows)]
pub fn system_prefers_dark() -> Option<bool> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let light: u32 = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_value("AppsUseLightTheme"))
        .ok()?;
    Some(light == 0)
}

/// The Windows "app mode" preference, `None` when unknown.
#[cfg(not(windows))]
pub fn system_prefers_dark() -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_resolve() {
        assert!(is_dark(ThemeMode::Dark));
        assert!(!is_dark(ThemeMode::Light));
        assert_eq!(is_dark(ThemeMode::System), system_prefers_dark().unwrap_or(true));
    }
}
