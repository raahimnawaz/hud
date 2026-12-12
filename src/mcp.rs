//! `hud mcp`: a Model Context Protocol server on stdio, so an agent such as
//! Claude Code can read what hud reads. Newline-delimited JSON-RPC 2.0:
//! `initialize`, `ping`, `tools/list` and `tools/call`. Written by hand
//! rather than with an SDK, to keep the binary small and free of an async
//! runtime. Every tool is a read; nothing here runs an action.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::core::config::Config;
use crate::core::portable;
use crate::headless::{document, outside_paths_trimmed, with_header};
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
        tool("list_projects", "Every project hud knows: root, branch, uncommitted file count, ahead/behind, other checkouts, branches and detected stack (ros2, compose, pcb, sim...).", none.clone(), false),
        tool("project_files", "One project's files grouped by the program that opens them (KiCad, FreeCAD, Webots, Jupyter, code by language), newest first, with size and modified time. Paths are relative to the project root.", project(true), false),
        tool("project_bom", "The bill of materials read from a project's KiCad schematic: value, footprint, quantity and references per line, and parts missing a footprint.", project(true), false),
        tool(
            "list_apps",
            "Installed and running engineering tools (CAD, EDA, simulators, Docker...). Name one app to also run its probes, such as Docker's containers.",
            json!({ "type": "object", "properties": { "app": { "type": "string", "description": "App id or name; runs that app's probes" } } }),
            false,
        ),
        tool("list_machines", "The owner's machines from hud's config, ~/.ssh/config and Tailscale, and whether each answers on its SSH port.", none.clone(), true),
        tool("list_actions", "The actions hud offers, with id, danger (SAFE, CAUTION, DESTRUCTIVE) and target machine. Reading only: nothing here runs them.", project(false), false),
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
    cache: HashMap<String, (Instant, Result<Value, String>)>,
}

impl Server<'_> {
    fn handle(&mut self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str);
        let (Some(id), Some(method)) = (id, method) else {
            // A notification, or a client's own response: nothing to say.
            return None;
        };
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
        let key = format!("{name} {args}");
        let fresh = self.cache.get(&key).filter(|(at, _)| at.elapsed() < CACHE_FOR).map(|(_, r)| r.clone());
        let outcome = match fresh {
            Some(r) => r,
            None => {
                let r = self.run(name, &args);
                self.cache.insert(key, (Instant::now(), r.clone()));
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
            "list_projects" => document("status", None, self.cfg),
            "project_files" => document("files", Some(&need("project")?), self.cfg),
            "project_bom" => document("bom", Some(&need("project")?), self.cfg),
            "list_apps" => document("apps", text("app")?.as_deref(), self.cfg),
            "list_machines" => document("machines", None, self.cfg),
            "list_actions" => document("actions", text("project")?.as_deref(), self.cfg),
            "audit_tail" => {
                let n = match args.get("lines") {
                    None | Some(Value::Null) => 20,
                    Some(v) => v.as_u64().filter(|n| (1..=200).contains(n)).ok_or("lines must be a whole number from 1 to 200")? as usize,
                };
                Ok(self.audit_tail(n))
            }
            _ => unreachable!("checked against tools()"),
        }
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
                trim_paths(&mut e, &roots);
                e
            })
            .collect();
        with_header(json!({ "entries": entries }))
    }
}

fn trim_paths(v: &mut Value, roots: &[&Path]) {
    match v {
        Value::String(s) => *s = outside_paths_trimmed(s, roots),
        Value::Array(a) => a.iter_mut().for_each(|x| trim_paths(x, roots)),
        Value::Object(o) => o.values_mut().for_each(|x| trim_paths(x, roots)),
        _ => {}
    }
}

/// Serve until stdin closes. stdout carries protocol messages only.
pub fn serve(cfg: &Config) -> i32 {
    let mut server = Server { cfg, cache: HashMap::new() };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg @ Value::Object(_)) => server.handle(&msg),
            Ok(_) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "expected one JSON-RPC object per line" } })),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("parse error: {e}") } })),
        };
        if let Some(r) = reply {
            if writeln!(out, "{r}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}
