//! How each OS spells power, quit and open. Paired with a Host, so the same
//! three backends serve local and remote execution.

use crate::core::action::{Action, Danger, PowerOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOS,
    Linux,
    Windows,
}

impl Platform {
    pub fn local() -> Platform {
        if cfg!(target_os = "macos") {
            Platform::MacOS
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Platform::MacOS => "macos",
            Platform::Linux => "linux",
            Platform::Windows => "windows",
        }
    }

    /// On macOS, power goes through System Events rather than `sudo
    /// shutdown`: apps are asked to quit, unsaved-work dialogs still appear,
    /// and hud never handles a password.
    pub fn power(self, op: PowerOp) -> Action {
        use Danger::*;
        use PowerOp::*;
        match (self, op) {
            (Platform::MacOS, Shutdown) => Action::new("Shut down", &["osascript", "-e", "tell app \"System Events\" to shut down"], Destructive),
            (Platform::MacOS, Restart) => Action::new("Restart", &["osascript", "-e", "tell app \"System Events\" to restart"], Destructive),
            (Platform::MacOS, Sleep) => Action::new("Sleep", &["pmset", "sleepnow"], Caution),
            (Platform::MacOS, Lock) => Action::new("Lock screen", &["pmset", "displaysleepnow"], Caution),
            (Platform::MacOS, Logout) => Action::new("Log out", &["osascript", "-e", "tell app \"System Events\" to log out"], Caution),
            // Over SSH, polkit refuses these without an agent; the fix is a
            // narrowly scoped sudoers entry, opt-in per host.
            (Platform::Linux, Shutdown) => Action::new("Shut down", &["systemctl", "poweroff"], Destructive),
            (Platform::Linux, Restart) => Action::new("Restart", &["systemctl", "reboot"], Destructive),
            (Platform::Linux, Sleep) => Action::new("Suspend", &["systemctl", "suspend"], Caution),
            (Platform::Linux, Lock) => Action::new("Lock session", &["loginctl", "lock-session"], Caution),
            (Platform::Linux, Logout) => Action::new("Log out", &["loginctl", "terminate-user", "$USER"], Caution),
            (Platform::Windows, Shutdown) => Action::new("Shut down", &["shutdown.exe", "/s", "/t", "0"], Destructive),
            (Platform::Windows, Restart) => Action::new("Restart", &["shutdown.exe", "/r", "/t", "0"], Destructive),
            (Platform::Windows, Sleep) => Action::new("Sleep", &["rundll32.exe", "powrprof.dll,SetSuspendState", "0,1,0"], Caution),
            (Platform::Windows, Lock) => Action::new("Lock workstation", &["rundll32.exe", "user32.dll,LockWorkStation"], Caution),
            (Platform::Windows, Logout) => Action::new("Log out", &["shutdown.exe", "/l"], Caution),
        }
    }

    /// Polite quit: the app gets to prompt about unsaved work. Never silently
    /// escalates to a kill.
    pub fn quit_app(self, pid: u32, name: &str) -> Action {
        match self {
            Platform::MacOS => {
                let sel = if name.starts_with("com.") { "application id" } else { "application" };
                Action::from_vec(
                    format!("Quit {name}"),
                    vec!["osascript".into(), "-e".into(), format!("tell {sel} \"{name}\" to quit")],
                    Danger::Caution,
                )
            }
            Platform::Linux => Action::from_vec(format!("Quit {name}"), vec!["kill".into(), "-TERM".into(), pid.to_string()], Danger::Caution),
            Platform::Windows => Action::from_vec(format!("Quit {name}"), vec!["taskkill.exe".into(), "/PID".into(), pid.to_string()], Danger::Caution),
        }
    }

    pub fn kill_app(self, pid: u32, name: &str) -> Action {
        let argv = match self {
            Platform::Windows => vec!["taskkill.exe".into(), "/F".into(), "/PID".into(), pid.to_string()],
            _ => vec!["kill".into(), "-9".into(), pid.to_string()],
        };
        Action::from_vec(format!("Force-kill {name}"), argv, Danger::Destructive)
    }

    /// Open `path` with a catalogue app, given its `launch:` block: a macOS
    /// bundle gets `open -a`, an `exec` gets the path appended. Anything else
    /// falls back to the system opener.
    pub fn open_with(self, launch: &serde_yaml::Value, path: &str) -> Action {
        let bundle = launch.get("open").and_then(|v| v.as_str()).filter(|_| self == Platform::MacOS);
        let exec: Option<Vec<String>> = launch.get("exec").and_then(|v| v.as_sequence()).map(|s| s.iter().filter_map(|x| x.as_str().map(String::from)).collect());
        let argv = match (bundle, exec) {
            (Some(b), _) => vec!["open".into(), "-a".into(), b.into(), path.into()],
            (None, Some(mut e)) if !e.is_empty() => {
                e.push(path.into());
                e
            }
            _ => return self.open_path(path),
        };
        Action::from_vec(format!("Open {path}"), argv, Danger::Safe).detached()
    }

    pub fn open_path(self, path: &str) -> Action {
        let argv: Vec<String> = match self {
            Platform::MacOS => vec!["open".into(), path.into()],
            Platform::Linux => vec!["xdg-open".into(), path.into()],
            Platform::Windows => vec!["cmd.exe".into(), "/c".into(), "start".into(), "".into(), path.into()],
        };
        Action::from_vec(format!("Open {path}"), argv, Danger::Safe).detached()
    }

    pub fn reveal(self, path: &str) -> Action {
        let argv: Vec<String> = match self {
            Platform::MacOS => vec!["open".into(), "-R".into(), path.into()],
            Platform::Linux => vec!["xdg-open".into(), path.into()],
            Platform::Windows => vec!["explorer.exe".into(), path.into()],
        };
        Action::from_vec("Reveal", argv, Danger::Safe).detached()
    }
}

#[cfg(test)]
mod open_with_tests {
    use super::*;
    use serde_yaml::Value;

    #[test]
    fn bundle_apps_open_the_file() {
        let l: Value = serde_yaml::from_str("{open: /Applications/KiCad/KiCad.app}").unwrap();
        assert_eq!(Platform::MacOS.open_with(&l, "/p/b.kicad_sch").argv, ["open", "-a", "/Applications/KiCad/KiCad.app", "/p/b.kicad_sch"]);
    }

    #[test]
    fn exec_apps_get_the_file_appended() {
        let l: Value = serde_yaml::from_str("{exec: [kicad]}").unwrap();
        let a = Platform::Linux.open_with(&l, "/p/b.kicad_sch");
        assert_eq!(a.argv, ["kicad", "/p/b.kicad_sch"]);
        assert!(a.detach && a.danger == Danger::Safe);
    }

    #[test]
    fn no_launch_falls_back_to_the_system_opener() {
        assert_eq!(Platform::MacOS.open_with(&Value::Null, "/p/x").argv, Platform::MacOS.open_path("/p/x").argv);
    }
}
