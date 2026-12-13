//! Drives mounted beside hud: what they are, and the argv that ejects or
//! erases one. Neither is ever built for the boot volume or the stick.

use std::path::PathBuf;

use crate::core::platform::Platform;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Drive {
    pub name: String,
    pub mount: PathBuf,
    /// The device, such as /dev/sdb1, where the OS names one.
    pub device: String,
    pub used: u64,
    pub total: u64,
    /// As sysinfo reports it: msdos, exfat, apfs, hfs, vfat, ext4...
    pub fs: String,
    pub removable: bool,
    pub boot: bool,
    pub stick: bool,
}

/// Drives and ports from the JSON file HUD_TEST_DRIVES names, in place of
/// this machine's; debug builds only, for tests.
pub fn fixture() -> Option<(Vec<Drive>, Vec<crate::core::serial::Port>)> {
    #[derive(serde::Deserialize)]
    struct F {
        drives: Vec<Drive>,
        ports: Vec<crate::core::serial::Port>,
    }
    if !cfg!(debug_assertions) {
        return None;
    }
    let f: F = serde_json::from_str(&std::fs::read_to_string(std::env::var_os("HUD_TEST_DRIVES")?).ok()?).ok()?;
    Some((f.drives, f.ports))
}

/// Every mounted volume other than the boot volume and the system's own,
/// with the stick hud runs from marked.
pub fn list() -> Vec<Drive> {
    if let Some((d, _)) = fixture() {
        return d;
    }
    let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() else { return vec![] };
    let stick = crate::core::portable::active().map(|s| crate::core::drivecopy::mount_of(&s.root));
    let mut out: Vec<Drive> = disks
        .iter()
        .filter(|d| {
            let m = d.mount_point().to_string_lossy();
            d.total_space() > 0 && m != "/" && (m.starts_with("/Volumes/") || m.starts_with("/media/") || m.starts_with("/run/media/") || m.starts_with("/mnt/") || cfg!(windows))
        })
        .map(|d| {
            let mount = d.mount_point().to_path_buf();
            let name = mount.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| mount.display().to_string());
            Drive {
                name,
                stick: stick.as_ref() == Some(&mount),
                boot: mount.as_os_str() == "/",
                device: d.name().to_string_lossy().into_owned(),
                used: d.total_space().saturating_sub(d.available_space()),
                total: d.total_space(),
                fs: d.file_system().to_string_lossy().to_lowercase(),
                removable: d.is_removable(),
                mount,
            }
        })
        .collect();
    out.sort_by(|a, b| a.mount.cmp(&b.mount));
    out.dedup_by(|a, b| a.mount == b.mount);
    out
}

/// The argv that ejects `d`, or None where hud doesn't eject.
pub fn eject_argv(p: Platform, d: &Drive) -> Option<Vec<String>> {
    if d.boot || d.stick {
        return None;
    }
    let v: Vec<String> = match p {
        Platform::MacOS => vec!["diskutil".into(), "eject".into(), d.mount.display().to_string()],
        // Unmount, then cut the power so the drive can be pulled.
        Platform::Linux => vec![
            "sh".into(),
            "-c".into(),
            r#"udisksctl unmount -b "$1" && udisksctl power-off -b "$1""#.into(),
            "hud-eject".into(),
            d.device.clone(),
        ],
        Platform::Windows => return None,
    };
    Some(v)
}

/// The argv that erases `d` in its own format and under its own name, or
/// None: the boot volume, the stick, a format hud can't recreate, or an OS
/// hud doesn't erase on.
pub fn erase_argv(p: Platform, d: &Drive) -> Option<Vec<String>> {
    if d.boot || d.stick || p != Platform::MacOS {
        return None;
    }
    let fs = match d.fs.as_str() {
        "msdos" | "fat32" | "vfat" => "FAT32",
        "exfat" => "ExFAT",
        "apfs" => "APFS",
        "hfs" | "hfs+" => "JHFS+",
        _ => return None,
    };
    Some(vec!["diskutil".into(), "eraseVolume".into(), fs.into(), d.name.clone(), d.mount.display().to_string()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(name: &str, fs: &str) -> Drive {
        Drive {
            name: name.into(),
            mount: PathBuf::from(format!("/Volumes/{name}")),
            device: "/dev/disk4s1".into(),
            used: 0,
            total: 1,
            fs: fs.into(),
            removable: true,
            boot: false,
            stick: false,
        }
    }

    #[test]
    fn erase_keeps_the_format_and_name() {
        let d = drive("My Backup", "msdos");
        assert_eq!(erase_argv(Platform::MacOS, &d).unwrap(), ["diskutil", "eraseVolume", "FAT32", "My Backup", "/Volumes/My Backup"]);
        assert_eq!(erase_argv(Platform::MacOS, &drive("X", "exfat")).unwrap()[2], "ExFAT");
        assert_eq!(erase_argv(Platform::MacOS, &drive("X", "apfs")).unwrap()[2], "APFS");
        assert_eq!(erase_argv(Platform::MacOS, &drive("X", "hfs")).unwrap()[2], "JHFS+");
        assert_eq!(erase_argv(Platform::MacOS, &drive("X", "ntfs")), None, "a format hud can't recreate is not erased");
        assert_eq!(erase_argv(Platform::Linux, &d), None);
        assert_eq!(erase_argv(Platform::Windows, &d), None);
    }

    #[test]
    fn eject_argv_per_platform() {
        let d = drive("BACKUP", "exfat");
        assert_eq!(eject_argv(Platform::MacOS, &d).unwrap(), ["diskutil", "eject", "/Volumes/BACKUP"]);
        assert_eq!(eject_argv(Platform::Linux, &d).unwrap(), ["sh", "-c", "udisksctl unmount -b \"$1\" && udisksctl power-off -b \"$1\"", "hud-eject", "/dev/disk4s1"]);
        assert_eq!(eject_argv(Platform::Windows, &d), None);
    }

    #[test]
    fn erase_and_eject_refuse_boot_and_stick() {
        for (boot, stick) in [(true, false), (false, true)] {
            let d = Drive { boot, stick, ..drive("BACKUP", "exfat") };
            assert_eq!(erase_argv(Platform::MacOS, &d), None);
            assert_eq!(eject_argv(Platform::MacOS, &d), None);
        }
    }
}
