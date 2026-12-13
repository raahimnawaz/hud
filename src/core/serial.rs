//! Serial ports, each named by the board behind it from its USB ids, and
//! the ESP32-S3 flash commands they offer.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_yaml::Value as Yaml;

use crate::core::action::Command;
use crate::core::driverules::{files_under, job_command, newest, Pick};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Port {
    pub path: String,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub product: Option<String>,
    /// From boards.yaml; None for ids it doesn't know.
    pub board: Option<String>,
    /// esp32s3, rp2040...: what decides how it is flashed.
    pub family: Option<String>,
}

#[derive(Clone, Debug)]
pub struct BoardEntry {
    pub vid: u16,
    pub pid: Option<u16>,
    pub name: String,
    pub family: Option<String>,
}

fn hex(v: Option<&Yaml>) -> Option<u16> {
    let s = match v? {
        Yaml::String(s) => s.clone(),
        Yaml::Number(n) => n.to_string(),
        _ => return None,
    };
    u16::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

/// The shipped boards.yaml.
pub fn table() -> Vec<BoardEntry> {
    crate::core::config::yaml_list(include_str!("../../catalog/boards.yaml"))
        .iter()
        .filter_map(|e| {
            Some(BoardEntry {
                vid: hex(e.get("vid"))?,
                pid: hex(e.get("pid")),
                name: e.get("name")?.as_str()?.to_string(),
                family: e.get("family").and_then(Yaml::as_str).map(String::from),
            })
        })
        .collect()
}

/// The board for these ids: an exact pid before a vendor-only entry.
pub fn name(vid: u16, pid: u16, table: &[BoardEntry]) -> Option<&BoardEntry> {
    table.iter().find(|b| b.vid == vid && b.pid == Some(pid)).or_else(|| table.iter().find(|b| b.vid == vid && b.pid.is_none()))
}

/// The serial ports now. On macOS only the call-out devices (cu.*), and
/// not the Bluetooth and debug-console ones every Mac has.
pub fn ports() -> Vec<Port> {
    if let Some((_, p)) = crate::core::drives::fixture() {
        return p;
    }
    let t = table();
    let mut out: Vec<Port> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !cfg!(target_os = "macos") || p.port_name.starts_with("/dev/cu."))
        .filter(|p| !p.port_name.contains("Bluetooth") && !p.port_name.contains("debug-console"))
        .map(|p| match p.port_type {
            serialport::SerialPortType::UsbPort(u) => {
                let b = name(u.vid, u.pid, &t);
                Port { path: p.port_name, vid: Some(u.vid), pid: Some(u.pid), product: u.product, board: b.map(|b| b.name.clone()), family: b.and_then(|b| b.family.clone()) }
            }
            _ => Port { path: p.port_name, vid: None, pid: None, product: None, board: None, family: None },
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

/// How to run esptool here: on PATH, or PlatformIO's Python if it has it.
pub fn esptool() -> Option<Vec<String>> {
    for name in ["esptool", "esptool.py"] {
        if which(name) {
            return Some(vec![name.to_string()]);
        }
    }
    let py = crate::core::portable::home().join(".platformio/penv/bin/python");
    let ok = std::process::Command::new(&py).args(["-c", "import esptool"]).output().is_ok_and(|o| o.status.success());
    ok.then(|| vec![py.to_string_lossy().into_owned(), "-m".into(), "esptool".into()])
}

fn which(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// The image an ESP32-S3 project flashes at 0x0: its own `flash_image`,
/// else the newest merged image a build left (*.merged.bin or
/// firmware.factory.bin).
fn image(root: &Path, own: Option<&PathBuf>) -> Result<PathBuf, Pick> {
    if let Some(p) = own {
        return Ok(p.clone());
    }
    let merged: Vec<(PathBuf, SystemTime)> = files_under(root)
        .into_iter()
        .filter(|(p, _)| p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.ends_with(".merged.bin") || n == "firmware.factory.bin"
        }))
        .collect();
    newest(&merged, &["bin".into()])
}

/// For each ESP32-S3 port, a flash command per project with an image, run
/// as a job. `projects` are (id, root, its own flash_image). Without
/// esptool there are no commands, only a note per port.
pub fn flash_commands(ports: &[Port], projects: &[(String, PathBuf, Option<PathBuf>)], esptool: Option<&[String]>) -> (Vec<Command>, Vec<(String, String)>) {
    let (mut cmds, mut notes) = (vec![], vec![]);
    for port in ports.iter().filter(|p| p.family.as_deref() == Some("esp32s3")) {
        let Some(tool) = esptool else {
            notes.push((port.path.clone(), "esptool not found: pip install esptool".into()));
            continue;
        };
        let short = Path::new(&port.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| port.path.clone());
        for (id, root, own) in projects {
            match image(root, own.as_ref()) {
                Ok(file) => {
                    let fname = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let mut run = tool.to_vec();
                    run.extend(["--chip", "esp32s3", "--port", &port.path, "write_flash", "0x0"].map(String::from));
                    run.push(file.to_string_lossy().into_owned());
                    cmds.push(job_command(
                        format!("serial.flash.{id}.{short}"),
                        format!("Flash {fname} ({id}) to ESP32-S3 on {short}"),
                        format!("{} → {} at 0x0", file.display(), port.path),
                        &format!("flash-{id}-{short}"),
                        run,
                        vec!["serial".into(), "flash".into(), id.clone(), port.path.clone()],
                    ));
                }
                Err(Pick::Tie(k)) => notes.push((port.path.clone(), format!("{k} images tie for newest in {id}"))),
                Err(Pick::None) => {}
            }
        }
    }
    (cmds, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Danger;

    fn port(path: &str, vid: u16, pid: u16) -> Port {
        let t = table();
        let b = name(vid, pid, &t);
        Port { path: path.into(), vid: Some(vid), pid: Some(pid), product: None, board: b.map(|b| b.name.clone()), family: b.and_then(|b| b.family.clone()) }
    }

    #[test]
    fn pid_beats_vid_only() {
        let t = table();
        assert_eq!(name(0x2E8A, 0x0003, &t).unwrap().name, "RP2040 (bootloader)");
        assert_eq!(name(0x2E8A, 0x000A, &t).unwrap().name, "RP2040");
        assert_eq!(name(0x303A, 0x1001, &t).unwrap().family.as_deref(), Some("esp32s3"));
    }

    #[test]
    fn unknown_ids_have_no_board() {
        assert!(name(0x1234, 0x5678, &table()).is_none());
    }

    #[test]
    fn esp32_flash_argv_is_exact() {
        let h = tempfile::tempdir().unwrap();
        let root = h.path().join("rover-esp");
        std::fs::create_dir_all(root.join(".pio/build/s3")).unwrap();
        std::fs::write(root.join(".pio/build/s3/firmware.factory.bin"), "x").unwrap();
        std::fs::write(root.join(".pio/build/s3/firmware.bin"), "x").unwrap();
        let ports = [port("/dev/cu.usbmodem1101", 0x303A, 0x1001)];
        let tool = vec!["esptool".to_string()];
        let (cmds, notes) = flash_commands(&ports, &[("rover-esp".into(), root.clone(), None)], Some(&tool));
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].id, "serial.flash.rover-esp.cu.usbmodem1101");
        assert_eq!(cmds[0].action.danger, Danger::Caution);
        let file = root.join(".pio/build/s3/firmware.factory.bin");
        let want = format!("esptool --chip esp32s3 --port /dev/cu.usbmodem1101 write_flash 0x0 {}", file.display());
        assert!(cmds[0].action.argv.join(" ").contains(&want), "{:?}", cmds[0].action.argv);
    }

    #[test]
    fn a_projects_own_image_wins() {
        let ports = [port("/dev/cu.usbmodem1101", 0x303A, 0x1001)];
        let tool = vec!["esptool".to_string()];
        let img = PathBuf::from("/p/fw/out.bin");
        let (cmds, _) = flash_commands(&ports, &[("fw".into(), PathBuf::from("/p/fw"), Some(img))], Some(&tool));
        assert!(cmds[0].action.argv.join(" ").ends_with("write_flash 0x0 /p/fw/out.bin"), "{:?}", cmds[0].action.argv);
    }

    #[test]
    fn no_esptool_no_command_but_a_note() {
        let ports = [port("/dev/cu.usbmodem1101", 0x303A, 0x1001)];
        let (cmds, notes) = flash_commands(&ports, &[("fw".into(), PathBuf::from("/p/fw"), Some(PathBuf::from("/p/fw/out.bin")))], None);
        assert!(cmds.is_empty());
        assert_eq!(notes, [("/dev/cu.usbmodem1101".to_string(), "esptool not found: pip install esptool".to_string())]);
    }

    #[test]
    fn other_boards_offer_no_flash() {
        let ports = [port("/dev/cu.usbserial-1", 0x1A86, 0x7523)];
        let tool = vec!["esptool".to_string()];
        let (cmds, notes) = flash_commands(&ports, &[("fw".into(), PathBuf::from("/p/fw"), Some(PathBuf::from("/p/fw/out.bin")))], Some(&tool));
        assert!(cmds.is_empty() && notes.is_empty());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod here {
    #[test]
    fn every_mac_port_listed_is_a_call_out_device() {
        for p in super::ports() {
            assert!(p.path.starts_with("/dev/cu.") && !p.path.contains("Bluetooth"), "{p:?}");
        }
    }
}
