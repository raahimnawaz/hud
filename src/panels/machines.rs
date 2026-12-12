//! Your machines, for the sphere: hud's configured hosts, the hosts in
//! ~/.ssh/config, and Tailscale peers when Tailscale is running. Reachability
//! is a plain TCP connect to the SSH port: no login, nothing run remotely.

use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::core::config::Config;
use crate::core::portable;

#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub source: &'static str,
    pub online: Option<bool>,
}

/// Host aliases with their HostName/Port from an ssh config. Wildcard
/// patterns are rules, not machines, so they are skipped.
pub fn parse_ssh_config(text: &str) -> Vec<(String, String, u16)> {
    let mut out: Vec<(String, String, u16)> = vec![];
    let mut current: Vec<usize> = vec![];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, val) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (k.to_lowercase(), v.trim().trim_start_matches('=').trim().to_string()),
            None => continue,
        };
        match key.as_str() {
            "host" => {
                current.clear();
                for alias in val.split_whitespace() {
                    if alias.contains(['*', '?', '!']) {
                        continue;
                    }
                    current.push(out.len());
                    out.push((alias.to_string(), alias.to_string(), 22));
                }
            }
            "match" => current.clear(),
            "hostname" => current.iter().for_each(|&i| out[i].1 = val.clone()),
            "port" => {
                let p = val.parse().unwrap_or(22);
                current.iter().for_each(|&i| out[i].2 = p);
            }
            _ => {}
        }
    }
    out
}

pub fn tailscale_peers() -> Vec<Machine> {
    let bin = crate::panels::systems::which("tailscale").unwrap_or_else(|| "/Applications/Tailscale.app/Contents/MacOS/Tailscale".into());
    if !Path::new(&bin).exists() {
        return vec![];
    }
    let out = crate::core::host::run_local(&[bin, "status".into(), "--json".into()], Duration::from_secs(4));
    if !out.ok() {
        return vec![];
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&out.stdout) else { return vec![] };
    if v["BackendState"] != "Running" {
        return vec![];
    }
    v["Peer"]
        .as_object()
        .map(|peers| {
            peers
                .values()
                .map(|p| Machine {
                    name: p["HostName"].as_str().unwrap_or("?").to_string(),
                    host: p["TailscaleIPs"][0].as_str().unwrap_or("").to_string(),
                    port: 22,
                    source: "tailscale",
                    online: p["Online"].as_bool(),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn reachable(host: &str, port: u16) -> bool {
    let Ok(addrs) = (host, port).to_socket_addrs() else { return false };
    addrs.take(2).any(|a| TcpStream::connect_timeout(&a, Duration::from_millis(1200)).is_ok())
}

pub fn discover(cfg: &Config) -> Vec<Machine> {
    let ssh = std::fs::read_to_string(portable::home().join(".ssh/config")).map(|t| parse_ssh_config(&t)).unwrap_or_default();
    let mut out: Vec<Machine> = vec![];
    for h in &cfg.hosts {
        let (host, port) = ssh.iter().find(|(a, _, _)| a == &h.alias).map(|(_, h, p)| (h.clone(), *p)).unwrap_or((h.alias.clone(), 22));
        let name = if h.label.is_empty() { h.alias.clone() } else { h.label.clone() };
        out.push(Machine { name, host, port, source: "hud", online: None });
    }
    for (alias, host, port) in ssh {
        if !out.iter().any(|m| m.name == alias) {
            out.push(Machine { name: alias, host, port, source: "ssh", online: None });
        }
    }
    // Running the tailscale CLI counts as running a tool on the host.
    if !portable::observing() && cfg.tailscale {
        for p in tailscale_peers() {
            if !out.iter().any(|m| m.name.eq_ignore_ascii_case(&p.name)) {
                out.push(p);
            }
        }
    }
    out
}

/// Fill in `online` for every machine not already known. In parallel: one
/// slow host must not hold up the rest.
pub fn probe_all(ms: &mut [Machine]) {
    let handles: Vec<_> = ms
        .iter()
        .map(|m| {
            let (h, p, known) = (m.host.clone(), m.port, m.online);
            std::thread::spawn(move || known.unwrap_or_else(|| reachable(&h, p)))
        })
        .collect();
    for (m, h) in ms.iter_mut().zip(handles) {
        m.online = Some(h.join().unwrap_or(false));
    }
}

pub fn spawn_watcher<M: Send + 'static>(cfg: Config, tx: Sender<M>, wrap: fn(Vec<Machine>) -> M) {
    std::thread::spawn(move || loop {
        if !crate::app::visible() {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        let mut ms = discover(&cfg);
        probe_all(&mut ms);
        if tx.send(wrap(ms)).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_secs(30));
    });
}

/// A stable spot on the globe for each machine, so it does not jump about
/// between scans. Latitudes stay clear of the poles, where the sphere's
/// projection bunches up.
pub fn place(name: &str) -> (f32, f32) {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in name.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let lon = ((h & 0xffff) as f32 / 65535.0 - 0.5) * 2.0 * 2.6;
    let lat = (((h >> 16) & 0xffff) as f32 / 65535.0 - 0.4) * 1.6;
    (lat, lon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_config_hosts_without_wildcards() {
        let text = "Host *\n  ServerAliveInterval 30\nHost pi robot\n  HostName 10.0.0.5\n  Port 2222\nHost devbox\n  HostName=dev.example.com\n";
        let h = parse_ssh_config(text);
        assert_eq!(h, vec![("pi".into(), "10.0.0.5".into(), 2222), ("robot".into(), "10.0.0.5".into(), 2222), ("devbox".into(), "dev.example.com".into(), 22)]);
    }

    #[test]
    fn places_are_stable_and_on_the_globe() {
        assert_eq!(place("pi"), place("pi"));
        let (lat, lon) = place("devbox");
        assert!(lat.abs() < 1.0 && lon.abs() <= 2.6);
    }
}
