//! `hud mcp`: a Model Context Protocol server on stdio, so an agent such as
//! Claude Code can read what hud reads. Newline-delimited JSON-RPC 2.0:
//! `initialize`, `ping`, `tools/list` and `tools/call`. Written by hand
//! rather than with an SDK, to keep the binary small and free of an async
//! runtime. Every tool is a read except run_action, which runs only an
//! action hud offers, by id, and puts CAUTION and DESTRUCTIVE ones to the
//! owner in the open hud window (see agent.rs).

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::agent::{self, Asked};
use crate::core::audit::AuditLog;
use crate::core::config::Config;
use crate::core::portable;
use crate::core::target::{run_action, RunError, Target};
use crate::headless::{document, offered, redact_paths, status_of, with_header, Remote};
use crate::panels::projects::discover;

/// Newest first. A client asking for one of these gets it back; any other
/// request gets the first.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// A burst of calls reuses one scan rather than re-running git each time.
const CACHE_FOR: Duration = Duration::from_secs(5);

fn tools() -> Value {
    let none = json!({ "type": "object", "properties": {} });
    let project = |required: bool| {
        let mut s = json!({ "type": "object", "properties": { "project": { "type": "string", "description": "Project id or name, any case, or a unique prefix" } } });
        if required {
            s["required"] = json!(["project"]);
        }
        s
    };
    let tool = |name: &str, description: &str, schema: Value, network: bool| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": schema,
            "annotations": { "readOnlyHint": true, "openWorldHint": network },
        })
    };
    json!([
        tool(
            "list_projects",
            "Every project hud knows, or one: root, branch, uncommitted files (count, and up to 50 paths with their state), upstream with ahead/behind (null when the branch tracks none), last fetch, the last 3 commit subjects, other checkouts, branches and detected stack (ros2, compose, pcb, sim...). Times come as seconds ago and as local ISO 8601. Ahead/behind are only as fresh as the last fetch; hud never fetches.",
            json!({ "type": "object", "properties": {
                "project": { "type": "string", "description": "Only this project: id or name, any case, or a unique prefix. Scans just it, so it is faster" },
                "dirty_only": { "type": "boolean", "description": "Only projects with uncommitted files in the main repo or any other checkout" },
            } }),
            false,
        ),
        tool("project_files", "One project's files grouped by the program that opens them (KiCad, FreeCAD, Webots, Jupyter, code by language), newest first, with a count per group, size, modified time (Unix seconds and local ISO 8601) and age in seconds. Paths are relative to the project root.", project(true), false),
        tool("project_bom", "The bill of materials read from a project's KiCad schematic: value, footprint, quantity and references per line, and parts missing a footprint.", project(true), false),
        tool(
            "list_apps",
            "Installed and running engineering tools (CAD, EDA, simulators, Docker...). Name one app to also run its read-only probe commands, such as `docker ps` for Docker's containers; they stay paused in observe mode.",
            json!({ "type": "object", "properties": { "app": { "type": "string", "description": "App id or name; runs that app's read-only probe commands" } } }),
            true,
        ),
        tool("list_drives", "Drives mounted beside hud (name, mount, size, format, removable, boot, stick) and serial ports named by board from their USB ids; what each drive's drives.yaml rule offers (ids for run_action: mirror, copy, eject; erase is the owner's alone and never listed) and notes on rules that offered nothing.", none.clone(), false),
        tool("list_machines", "The owner's machines from hud's config, ~/.ssh/config and Tailscale, and whether each answers on its SSH port.", none.clone(), true),
        tool("list_actions", "The actions hud offers, with id, danger (SAFE, CAUTION, DESTRUCTIVE) and target machine. Reading only: nothing here runs them.", project(false), false),
        json!({
            "name": "run_action",
            "description": "Run one action hud offers, by its id from list_actions. SAFE actions run at once. CAUTION and DESTRUCTIVE ones wait for the owner to approve them in the open hud window and are refused when no window is open; the owner can also make SAFE ones wait. Observe mode refuses everything. Every call is in the audit log as the agent's. Returns the outcome: done, failed, denied, timed out, refused or blocked.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string", "description": "An action id from list_actions, exactly" } }, "required": ["id"] },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false },
        }),
        tool(
            "audit_tail",
            "The most recent lines of hud's audit log: every action hud was asked to run and its outcome.",
            json!({ "type": "object", "properties": { "lines": { "type": "integer", "minimum": 1, "maximum": 200, "description": "How many lines, newest last (default 20)" } } }),
            false,
        ),
    ])
}

struct Server<'a> {
    cfg: &'a Config,
    cache: HashMap<String, (Instant, Value)>,
}

impl Server<'_> {
    fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str);
        let (Some(id), Some(method)) = (id, method) else {
            // A notification, or a client's own response: nothing to say.
            return None;
        };
        if !(id.is_string() || id.is_number()) {
            return Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "id must be a string or a number" } }));
        }
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => self.call(&params),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
        let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "hud", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "hud is a read-only view of the owner's projects, engineering tools and machines. Use list_projects first; project ids from it work in the other tools.",
        })
    }

    fn call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        if !tools().as_array().unwrap().iter().any(|t| t["name"] == name) {
            return Err((-32602, format!("unknown tool: {name}")));
        }
        if name == "run_action" {
            return Ok(self.run_action(&args));
        }
        let key = format!("{name} {args}");
        self.cache.retain(|_, (at, _)| at.elapsed() < CACHE_FOR);
        let outcome = match self.cache.get(&key) {
            Some((_, doc)) => Ok(doc.clone()),
            None => {
                let r = self.run(name, &args);
                // Only successes: a project added a moment ago must be found.
                if let Ok(doc) = &r {
                    self.cache.insert(key, (Instant::now(), doc.clone()));
                }
                r
            }
        };
        Ok(match outcome {
            Ok(doc) => json!({ "content": [{ "type": "text", "text": doc.to_string() }], "structuredContent": doc, "isError": false }),
            // A bad name is the agent's to fix: a tool error it can read.
            Err(msg) => json!({ "content": [{ "type": "text", "text": msg }], "isError": true }),
        })
    }

    fn run(&self, tool: &str, args: &Value) -> Result<Value, String> {
        let text = |key: &str| -> Result<Option<String>, String> {
            match args.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(other) => Err(format!("{key} must be a string, not {other}")),
            }
        };
        let need = |key: &str| -> Result<String, String> { text(key)?.ok_or_else(|| format!("{key} is required")) };
        match tool {
            "list_projects" => {
                let dirty_only = match args.get("dirty_only") {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(other) => return Err(format!("dirty_only must be true or false, not {other}")),
                };
                match text("project")? {
                    Some(p) => {
                        let mut doc = with_header(status_of(self.cfg, &p)?);
                        if dirty_only {
                            doc["projects"].as_array_mut().unwrap().retain(|p| p["dirty"] != 0 || p["checkouts"].as_array().is_some_and(|c| c.iter().any(|c| c["dirty"] != 0)));
                        }
                        Ok(doc)
                    }
                    None => document("status", dirty_only.then_some("dirty"), self.cfg),
                }
            }
            "project_files" => document("files", Some(&need("project")?), self.cfg),
            "project_bom" => document("bom", Some(&need("project")?), self.cfg),
            "list_apps" => document("apps", text("app")?.as_deref(), self.cfg),
            "list_machines" => document("machines", None, self.cfg),
            "list_drives" => document("drives", None, self.cfg),
            "list_actions" => document("actions", text("project")?.as_deref(), self.cfg),
            "audit_tail" => {
                let n = match args.get("lines") {
                    None | Some(Value::Null) => 20,
                    Some(v) => v
                        .as_u64()
                        .or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0).map(|f| f as u64))
                        .filter(|n| (1..=200).contains(n))
                        .ok_or("lines must be a whole number from 1 to 200")? as usize,
                };
                Ok(self.audit_tail(n))
            }
            _ => unreachable!("checked against tools()"),
        }
    }

    /// One agent action, start to finish. Never cached: each call is a
    /// request, and afterwards the reads are stale, so the cache is emptied.
    fn run_action(&mut self, args: &Value) -> Value {
        let id = match args.get("id").and_then(Value::as_str) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => return tool_error("id is required: an action id from list_actions".into()),
        };
        let audit = AuditLog::new(None);
        let mut target = Target::local();
        let here = target.label();
        // Probe a host only when the id names one of its power actions.
        // A remote job's attach, detach and stop: jobs.<verb>.<alias>.<name>.
        let job_host = job_host(&id);
        let remote = match self.cfg.hosts.iter().find(|h| (id.starts_with("power.") && id.ends_with(&format!(".{}", h.alias))) || job_host.as_deref() == Some(h.alias.as_str())) {
            Some(h) => Remote::Only(&h.alias),
            None => Remote::None,
        };
        let action = match agent::resolve(offered(self.cfg, remote), &id) {
            Ok(a) => a,
            Err(msg) => {
                audit.record(&agent::unknown(&id), &here, "refused: unknown action id", None, "");
                return tool_error(msg);
            }
        };
        self.cache.clear();
        let outcome = if portable::observing() {
            audit.record(&action, &here, "blocked: observe mode", None, "");
            json!({ "outcome": "blocked", "message": "hud is in observe mode on this machine; nothing runs until the owner unlocks it" })
        } else {
            match agent::ask_window(&id, self.cfg) {
                Asked::Answered(v) => v,
                Asked::Closed => {
                    // An approved action may still have been running.
                    audit.record(&action, &here, "unknown: the hud window closed before reporting", None, "");
                    json!({ "outcome": "unknown", "message": "the hud window closed before reporting; if the owner approved it, it may have run (audit_tail shows what the window logged)" })
                }
                Asked::NoWindow if agent::needs_owner(&action, self.cfg) => {
                    audit.record(&action, &here, "refused: no hud window open for approval", None, "");
                    json!({ "outcome": "refused", "message": format!("this {} action needs the owner's approval in an open hud window, and none is open", action.danger.name()) })
                }
                Asked::NoWindow => match run_action(&action, &mut target) {
                    Ok(c) => {
                        audit.record(&action, &here, if c.ok() { "done" } else { "failed" }, Some(c.code), "");
                        json!({ "outcome": if c.ok() { "done" } else { "failed" }, "returncode": c.code })
                    }
                    Err(RunError::PowerDenied(m)) => {
                        audit.record(&action, &here, "denied", None, &m);
                        json!({ "outcome": "refused", "message": m })
                    }
                },
            }
        };
        let projects = discover(self.cfg);
        let roots: Vec<&Path> = projects.iter().map(|p| p.root.as_path()).collect();
        let mut doc = with_header(json!({ "id": id, "title": action.title, "danger": action.danger.name() }));
        if let (Some(d), Some(o)) = (doc.as_object_mut(), outcome.as_object()) {
            for (k, v) in o {
                d.insert(k.clone(), v.clone());
            }
        }
        trim_paths(&mut doc, &roots);
        let ok = doc["outcome"] == "done";
        let text = match doc.get("message").and_then(Value::as_str) {
            Some(m) => format!("{}: {m}", doc["outcome"].as_str().unwrap_or("?")),
            None => doc["outcome"].as_str().unwrap_or("?").to_string(),
        };
        json!({ "content": [{ "type": "text", "text": text }], "structuredContent": doc, "isError": !ok })
    }

    /// The last `n` audit lines, with any path outside the project roots
    /// cut to its file name, as everywhere else an agent reads.
    fn audit_tail(&self, n: usize) -> Value {
        let text = std::fs::read_to_string(portable::state_dir().join("audit.log")).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let projects = discover(self.cfg);
        let roots: Vec<&Path> = projects.iter().map(|p| p.root.as_path()).collect();
        let entries: Vec<Value> = lines[lines.len().saturating_sub(n)..]
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|mut e| {
                // Error text can quote any path on the machine; the outcome
                // and return code say what an agent needs.
                if let Some(o) = e.as_object_mut() {
                    o.remove("detail");
                }
                trim_paths(&mut e, &roots);
                e
            })
            .collect();
        with_header(json!({ "entries": entries }))
    }
}

fn tool_error(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

/// The host in a remote job's id, jobs.<verb>.<alias>.<session>. Session
/// names have no dots; an alias may.
fn job_host(id: &str) -> Option<String> {
    let rest = id.strip_prefix("jobs.")?.split_once('.')?.1;
    rest.rsplit_once('.').map(|(alias, _)| alias.to_string())
}

fn trim_paths(v: &mut Value, roots: &[&Path]) {
    match v {
        Value::String(s) => *s = redact_paths(s, roots),
        Value::Array(a) => a.iter_mut().for_each(|x| trim_paths(x, roots)),
        Value::Object(o) => o.values_mut().for_each(|x| trim_paths(x, roots)),
        _ => {}
    }
}

/// One line from the client, already parsed: a reply, a batch of replies,
/// or nothing for a notification.
fn reply(server: &mut Server, line: &[u8]) -> Option<Value> {
    match serde_json::from_slice::<Value>(line) {
        Ok(msg @ Value::Object(_)) => server.handle(&msg),
        // Batches: allowed by the 2025-03-26 revision, harmless elsewhere.
        Ok(Value::Array(items)) if !items.is_empty() => {
            let replies: Vec<Value> = items
                .iter()
                .filter_map(|m| if m.is_object() { server.handle(m) } else { Some(invalid("expected a JSON-RPC object")) })
                .collect();
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        Ok(_) => Some(invalid("expected one JSON-RPC object per line")),
        Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } })),
    }
}

fn invalid(message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": message } })
}

/// Serve until stdin closes. stdout carries protocol messages only. Requests
/// are answered one at a time, in order.
pub fn serve(cfg: &Config) -> i32 {
    let mut server = Server { cfg, cache: HashMap::new() };
    let mut input = std::io::stdin().lock();
    let mut out = std::io::stdout();
    let mut line = Vec::new();
    loop {
        line.clear();
        // Bytes, not str: one bad byte is a parse error, not the end.
        match input.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Some(r) = reply(&mut server, &line) {
            if writeln!(out, "{r}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}

#[cfg(test)]
mod job_host_tests {
    #[test]
    fn a_job_id_names_its_host_even_with_dots_in_the_alias() {
        assert_eq!(super::job_host("jobs.stop.pi.lan.hud-demo-build-1a2b").as_deref(), Some("pi.lan"));
        assert_eq!(super::job_host("jobs.attach.box.hud-x-y-0000").as_deref(), Some("box"));
        assert_eq!(super::job_host("jobs.start.hud-x-y-0000"), None);
    }
}
