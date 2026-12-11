//! Building a stick: `hud --make-stick DIR` copies the running program into
//! `DIR/bin/<os>-<cpu>/hud/`, writes the launchers, the stick marker, an
//! empty `hud-data/` and a manifest of file hashes. Run it once on each OS a
//! stick should serve; each run adds that OS and re-hashes the whole stick.

use std::path::Path;

use crate::core::{manifest, portable};

const LAUNCH_MAC: &str = "#!/bin/sh
# hud, portable. Double-click in Finder or run from a terminal.
here=\"$(cd \"$(dirname \"$0\")\" && pwd)\"
exec \"$here/bin/macos-$(uname -m)/hud/hud\" \"$@\"
";

const LAUNCH_LINUX: &str = "#!/bin/sh
# hud, portable.
here=\"$(cd \"$(dirname \"$0\")\" && pwd)\"
exec \"$here/bin/linux-$(uname -m)/hud/hud\" \"$@\"
";

const LAUNCH_WINDOWS: &str = "@echo off\r\nrem hud, portable.\r\n\"%~dp0bin\\windows-%PROCESSOR_ARCHITECTURE%\\hud\\hud.exe\" %*\r\n";

const MARKER_TEXT: &str = "# This folder is a portable hud. Everything hud writes goes to hud-data/.\nversion = 1\n";

/// Named the way each launcher spells it: `uname -m` on macOS and Linux,
/// `%PROCESSOR_ARCHITECTURE%` on Windows.
pub fn platform_dir() -> String {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let arch = match (os, arch) {
        ("macos", "aarch64") => "arm64",
        ("windows", "x86_64") => "AMD64",
        ("windows", "aarch64") => "ARM64",
        (_, a) => a,
    };
    format!("{os}-{arch}")
}

pub fn make(root: &Path) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let dest_dir = root.join("bin").join(platform_dir()).join("hud");
    std::fs::create_dir_all(&dest_dir)?;
    let dest = dest_dir.join(exe.file_name().unwrap_or_default());
    // Rebuilding a stick from the copy running on it would copy a file onto itself.
    if dest.canonicalize().ok() != exe.canonicalize().ok() {
        std::fs::copy(&exe, &dest)?;
    }
    std::fs::write(root.join(portable::MARKER), MARKER_TEXT)?;
    std::fs::create_dir_all(root.join("hud-data").join("config"))?;
    for (name, text, executable) in [("hud.command", LAUNCH_MAC, true), ("hud.sh", LAUNCH_LINUX, true), ("hud.bat", LAUNCH_WINDOWS, false)] {
        let p = root.join(name);
        std::fs::write(&p, text)?;
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
        }
        let _ = executable;
    }
    let n = manifest::build(root)?;
    println!("built a stick for {} in {}", platform_dir(), root.display());
    println!("hashed {n} file(s) into {}", manifest::NAME);
    let launcher = if cfg!(windows) { "hud.bat" } else if cfg!(target_os = "macos") { "hud.command" } else { "hud.sh" };
    println!("start it with: {}", root.join(launcher).display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_built_stick_verifies_and_launches_by_its_own_name() {
        let d = tempfile::tempdir().unwrap();
        make(d.path()).unwrap();
        assert!(d.path().join(portable::MARKER).is_file());
        assert_eq!(manifest::verify(d.path(), Some(&platform_dir())), None);
        // The launcher's path must name the folder the binary went into.
        if cfg!(target_os = "macos") {
            assert!(LAUNCH_MAC.contains("bin/macos-$(uname -m)/hud/hud"));
            assert!(d.path().join("bin/macos-arm64/hud").exists() || d.path().join("bin/macos-x86_64/hud").exists());
        }
    }
}
