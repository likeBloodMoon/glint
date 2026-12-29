const MIB: u64 = 1024 * 1024;

/// Default cache budget: an eighth of RAM within 256 MiB..=2 GiB, or 512 MiB when RAM is unknown.
pub fn default_budget_bytes(total_ram_bytes: Option<u64>) -> usize {
    total_ram_bytes.map_or(512 * MIB, |ram| (ram / 8).clamp(256 * MIB, 2048 * MIB)) as usize
}

/// Installed physical memory, if the platform reports it.
#[cfg(windows)]
pub fn total_ram_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    // SAFETY: MEMORYSTATUSEX is plain integers, and dwLength is set as the call requires.
    let (ok, status) = unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut status), status)
    };
    (ok != 0 && status.ullTotalPhys > 0).then_some(status.ullTotalPhys)
}

/// Installed physical memory, if the platform reports it.
#[cfg(target_os = "linux")]
pub fn total_ram_bytes() -> Option<u64> {
    parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// Installed physical memory, if the platform reports it.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn total_ram_bytes() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn parse_meminfo(text: &str) -> Option<u64> {
    let rest = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
    rest.split_whitespace().next()?.parse::<u64>().ok()?.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_is_an_eighth_clamped() {
        let gib = 1024 * MIB;
        assert_eq!(default_budget_bytes(None) as u64, 512 * MIB);
        assert_eq!(default_budget_bytes(Some(0)) as u64, 256 * MIB);
        assert_eq!(default_budget_bytes(Some(8 * gib)) as u64, gib);
        assert_eq!(default_budget_bytes(Some(64 * gib)) as u64, 2 * gib);
        assert_eq!(default_budget_bytes(Some(u64::MAX)) as u64, 2 * gib);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn meminfo() {
        assert_eq!(parse_meminfo("MemFree: 1 kB\nMemTotal:       2048 kB\n"), Some(2048 * 1024));
        assert_eq!(parse_meminfo("MemTotal: lots"), None);
        assert_eq!(parse_meminfo(""), None);
        assert!(total_ram_bytes().is_some_and(|b| b > 0));
    }
}
