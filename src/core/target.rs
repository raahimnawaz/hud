//! A Target pairs a Host (where) with a Platform (how), and the runner is the
//! single choke point every side effect passes through.

use std::time::Duration;

use crate::core::action::{Action, Completed, Danger, PowerOp};
use crate::core::host::Host;
use crate::core::platform::Platform;

#[derive(Clone, Debug)]
pub struct Target {
    pub host: Host,
    pub platform: Platform,
    pub online: bool,
    pub detail: String,
}

impl Target {
    pub fn local() -> Self {
        Target { host: Host::Local, platform: Platform::local(), online: true, detail: String::new() }
    }

    pub fn label(&self) -> String {
        if self.host.is_local() {
            format!("this machine ({})", self.platform.id())
        } else {
            format!("{} ({})", self.host.alias(), self.platform.id())
        }
    }

    /// Remote hosts must be explicitly opted into power control.
    pub fn allows_power(&self) -> bool {
        match &self.host {
            Host::Local => true,
            Host::Ssh { allow_power, .. } => *allow_power,
        }
    }
}

#[derive(Debug)]
pub enum RunError {
    PowerDenied(String),
}

/// The allow_power check lives here, not in the power panel, so nothing
/// holding a power Action can route around it.
pub fn run_action(action: &Action, target: &mut Target) -> Result<Completed, RunError> {
    if action.is_power && !target.allows_power() {
        return Err(RunError::PowerDenied(format!(
            "{} has allow_power = false. Enable it in config.toml before this host can be powered off from hud.",
            target.label()
        )));
    }
    if !target.online {
        return Ok(Completed::fail(format!("{} is offline", target.label())));
    }
    if action.detach {
        target.host.spawn(&action.argv);
        return Ok(Completed::default());
    }
    let result = target.host.run(&action.argv, Duration::from_secs(20));
    // A shutdown over SSH kills our own connection: that is success.
    if action.is_power && !target.host.is_local() {
        target.online = false;
        target.detail = "powered down from hud".into();
    }
    Ok(result)
}

pub fn power_action(op: PowerOp, target_key: &str, target: &Target) -> Action {
    let mut a = target.platform.power(op);
    a.is_power = true;
    a.target = Some(target_key.to_string());
    a
}

#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    None,
    /// Press y.
    Keypress,
    /// Type a phrase: CONFIRM locally, the host alias remotely, because
    /// "shut down the wrong machine" is the mistake no timing gesture catches.
    Type(String),
}

pub fn gate_for(danger: Danger, target: &Target) -> Gate {
    match danger {
        Danger::Safe => Gate::None,
        Danger::Caution => Gate::Keypress,
        Danger::Destructive if target.host.is_local() => Gate::Type("CONFIRM".into()),
        Danger::Destructive => Gate::Type(target.host.alias().to_string()),
    }
}

/// The gate for this action: its own phrase, when it names one and is
/// DESTRUCTIVE, else the gate its danger and target call for.
pub fn gate_for_action(a: &Action, target: &Target) -> Gate {
    match (&a.phrase, a.danger) {
        (Some(p), Danger::Destructive) => Gate::Type(p.clone()),
        _ => gate_for(a.danger, target),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(allow: bool) -> Target {
        Target {
            host: Host::Ssh { alias: "rig-01".into(), allow_power: allow },
            platform: Platform::Linux,
            online: true,
            detail: String::new(),
        }
    }

    #[test]
    fn gates_follow_danger_and_name_the_host() {
        let local = Target::local();
        assert_eq!(gate_for(Danger::Safe, &local), Gate::None);
        assert_eq!(gate_for(Danger::Caution, &local), Gate::Keypress);
        assert_eq!(gate_for(Danger::Destructive, &local), Gate::Type("CONFIRM".into()));
        assert_eq!(gate_for(Danger::Destructive, &remote(true)), Gate::Type("rig-01".into()));
    }

    #[test]
    fn power_is_refused_on_hosts_not_opted_in() {
        let mut t = remote(false);
        let a = power_action(PowerOp::Shutdown, "rig-01", &t);
        assert!(matches!(run_action(&a, &mut t), Err(RunError::PowerDenied(_))));
        assert!(t.online, "a refused action must not touch the target");
    }

    #[test]
    fn a_phrase_replaces_confirm_for_destructive() {
        let local = Target::local();
        let mut a = Action::new("Erase BACKUP", &["true"], Danger::Destructive);
        a.phrase = Some("BACKUP".into());
        assert_eq!(gate_for_action(&a, &local), Gate::Type("BACKUP".into()));
        a.danger = Danger::Caution;
        assert_eq!(gate_for_action(&a, &local), Gate::Keypress);
        a.phrase = None;
        a.danger = Danger::Destructive;
        assert_eq!(gate_for_action(&a, &local), Gate::Type("CONFIRM".into()));
    }
}
