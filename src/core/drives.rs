//! Drives mounted beside hud: what they are, and the argv that ejects or
//! erases one. Neither is ever built for the boot volume or the stick.

use std::path::{Path, PathBuf};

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
    let stick = crate::core::portable::active().map(|s| crate::core::drivecopy::mount_of(&s.root));
    let mut out: Vec<Drive> = mounts().into_iter().filter(|d| !d.boot).collect();
    mark_stick(&mut out, stick.as_deref());
    out
}

/// The boot volume and every drive mounted where removable drives go.
pub fn mounts() -> Vec<Drive> {
    let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() else { return vec![] };
    let mut out: Vec<Drive> = disks
        .iter()
        .filter(|d| {
            let m = d.mount_point().to_string_lossy();
            d.total_space() > 0 && (m == "/" || ["/Volumes/", "/media/", "/run/media/", "/mnt/"].iter().any(|p| m.starts_with(p)) || cfg!(windows))
        })
        .map(|d| {
            let mount = d.mount_point().to_path_buf();
            let label = d.name().to_string_lossy().into_owned();
            let name = match mount.file_name() {
                Some(n) => n.to_string_lossy().into_owned(),
                None if !label.is_empty() => label.clone(),
                None => mount.display().to_string(),
            };
            Drive {
                name,
                stick: false,
                boot: mount.as_os_str() == "/",
                device: device_of(&mount, &label),
                used: d.total_space().saturating_sub(d.available_space()),
                total: d.total_space(),
                fs: d.file_system().to_string_lossy().to_lowercase(),
                removable: d.is_removable(),
                mount,
            }
        })
        .collect();
    out.sort_by_key(|d| (!d.boot, d.mount.clone()));
    out.dedup_by(|a, b| a.mount == b.mount);
    out
}

/// The device node behind a mount. sysinfo gives it on Linux but the
/// volume name on macOS, where statfs has the node.
#[cfg(target_os = "macos")]
pub fn device_of(mount: &Path, _name: &str) -> String {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(mount.as_os_str().as_bytes()) else { return String::new() };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(st.f_mntfromname.as_ptr()) }.to_string_lossy().into_owned()
}

#[cfg(not(target_os = "macos"))]
pub fn device_of(_mount: &Path, name: &str) -> String {
    name.to_string()
}

/// The disk a partition is on: /dev/disk4s1 → disk4, /dev/sdb1 → sdb,
/// /dev/nvme0n1p2 → nvme0n1.
pub fn whole_disk(device: &str) -> String {
    let d = device.trim_start_matches("/dev/");
    if let Some(rest) = d.strip_prefix("disk") {
        let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
        return format!("disk{n}");
    }
    if d.starts_with("nvme") || d.starts_with("mmcblk") {
        return match d.rfind('p') {
            Some(i) if i > 0 && d[i + 1..].chars().all(|c| c.is_ascii_digit()) && !d[i + 1..].is_empty() => d[..i].to_string(),
            _ => d.to_string(),
        };
    }
    d.trim_end_matches(|c: char| c.is_ascii_digit()).to_string()
}

/// Mark the stick, and every other partition on the stick's disk: ejecting
/// one ejects the whole disk, the stick with it.
pub fn mark_stick(drives: &mut [Drive], stick: Option<&Path>) {
    let Some(stick) = stick else { return };
    let disk = drives.iter().find(|d| d.mount == stick).map(|d| whole_disk(&d.device)).filter(|w| !w.is_empty());
    for d in drives.iter_mut() {
        if d.mount == stick || (disk.is_some() && !d.device.is_empty() && disk.as_deref() == Some(whole_disk(&d.device).as_str())) {
            d.stick = true;
        }
    }
}

/// The argv that ejects `d`, or None where hud doesn't eject.
pub fn eject_argv(p: Platform, d: &Drive) -> Option<Vec<String>> {
    if d.boot || d.stick || !d.removable {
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
/// None: the boot volume, the stick (or its disk), an internal volume, a format hud can't recreate, or an OS
/// hud doesn't erase on.
pub fn erase_argv(p: Platform, d: &Drive) -> Option<Vec<String>> {
    if d.boot || d.stick || !d.removable || p != Platform::MacOS {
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

    #[test]
    fn internal_volumes_get_no_erase_or_eject() {
        let d = Drive { removable: false, ..drive("Scratch", "apfs") };
        assert_eq!(erase_argv(Platform::MacOS, &d), None);
        assert_eq!(eject_argv(Platform::MacOS, &d), None);
    }

    #[test]
    fn whole_disk_of_a_partition() {
        assert_eq!(whole_disk("/dev/disk4s1"), "disk4");
        assert_eq!(whole_disk("/dev/disk3s1s1"), "disk3");
        assert_eq!(whole_disk("/dev/sdb1"), "sdb");
        assert_eq!(whole_disk("/dev/nvme0n1p2"), "nvme0n1");
    }

    #[test]
    fn a_partition_on_the_sticks_disk_counts_as_the_stick() {
        let mut ds = vec![
            Drive { device: "/dev/disk4s1".into(), ..drive("HUD", "exfat") },
            Drive { device: "/dev/disk4s2".into(), ..drive("DATA", "exfat") },
            Drive { device: "/dev/disk5s1".into(), ..drive("BACKUP", "exfat") },
        ];
        mark_stick(&mut ds, Some(Path::new("/Volumes/HUD")));
        assert_eq!(ds.iter().map(|d| d.stick).collect::<Vec<_>>(), [true, true, false]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_device_is_the_disk_node_not_the_volume_name() {
        let d = device_of(Path::new("/"), "Macintosh HD");
        assert!(d.starts_with("/dev/disk"), "{d}");
    }
}
