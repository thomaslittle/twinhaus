//! Loopback MCP server (streamable HTTP, JSON responses) that gives an agent
//! a few compact tools over the user's home.  Bound to 127.0.0.1 with a random
//! bearer token; OriginLM attaches it to the user's own agent session, and
//! `twinhaus mcp` bridges it to stdio for agents run outside the app.
//!
//! Tool descriptions are deliberately terse: they ride along in every turn.

use std::io::Read;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};

pub const TOOLS: [&str; 4] = ["home_read", "home_apply", "catalog", "devices"];

/// A tool call forwarded to the app thread, answered through `reply`.
pub struct ToolCall {
    pub name: String,
    pub args: Value,
    pub reply: std::sync::mpsc::Sender<ToolReply>,
}

pub struct ToolReply {
    pub text: String,
    pub is_error: bool,
}

#[derive(Clone)]
pub struct McpInfo {
    pub url: String,
    pub token: String,
}

fn tool_list() -> Value {
    json!({ "tools": [
        {
            "name": "home_read",
            "description": "Read the open room (and the list of rooms in the house): room size/finishes/roof and every item as `id kind @x,z y yaw size(w,h,d)` in feet. plan:true adds an ASCII floor plan (1 char = 0.5 ft).",
            "inputSchema": {"type": "object", "properties": {"plan": {"type": "boolean"}}}
        },
        {
            "name": "home_apply",
            "description": "Apply edits in ONE batched call. ops: [{\"room\":{size:[w,d,h],walls,floor,roof?:flat|arch|gable|shed,peak?:ft,name}}, {\"add\":{kind,at:[x,z],yaw?,size?:[w,h,d],color?,material?,id?,label?,wall?:left|right|back|front (wall items: at=[along,y]),inches?,hue?,image?:N (attached image number, for art/poster/photo.frame),parts?:[...] (kind custom: box/cyl/cone/rod/sphere parts, see skill)}}, {\"move\":{id,at,y?,wall? (move a wall piece to another wall)}}, {\"rotate\":{id,yaw}}, {\"set\":{id,size?,color?,material?,label?,image?,parts?}}, {\"remove\":id}, {\"light\":{id,on?,bri?:0-100,color?:\"#hex\"|name,ct?:kelvin}}, {\"ha\":{id,service,data?}}, {\"scene\":warm|focus|movie|night|party}, {\"template\":garden_studio|empty}, {\"focus\":id}, {\"new_room\":name|{name,size,walls,floor,roof,peak,at:[x,z] plan position}}, {\"open_room\":name}, {\"rename_room\":newname|{from,to}}, {\"remove_room\":name}]. Ops after new_room/open_room apply to that room. Degrees, feet.",
            "inputSchema": {"type": "object", "properties": {"ops": {"type": "array", "items": {"type": "object"}}}, "required": ["ops"]}
        },
        {
            "name": "catalog",
            "description": "Placeable kinds with default sizes [w,h,d] ft.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "devices",
            "description": "Devices found on the user's network and Hue lights, with which item each is bound to.",
            "inputSchema": {"type": "object", "properties": {}}
        }
    ]})
}

/// Starts the server on an ephemeral loopback port.  Tool calls arrive on
/// `calls`; the app answers each through its reply channel.
pub fn start(calls: futures::channel::mpsc::UnboundedSender<ToolCall>) -> Result<McpInfo> {
    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("{e}"))?;
    let port = server.server_addr().to_ip().context("loopback address")?.port();
    let token: String = {
        use rand::RngExt;
        let mut rng = rand::rng();
        (0..48).map(|_| char::from(b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789"[rng.random_range(0..56)])).collect()
    };
    let info = McpInfo { url: format!("http://127.0.0.1:{port}/mcp"), token: token.clone() };
    // Let `twinhaus mcp` (stdio bridge for external agents) find us.
    let descriptor = json!({ "url": info.url, "token": token, "pid": std::process::id() });
    let path = crate::app::data_dir().join("mcp.json");
    let _ = std::fs::create_dir_all(crate::app::data_dir());
    let _ = std::fs::write(&path, descriptor.to_string());

    std::thread::Builder::new()
        .name("twinhaus-mcp".into())
        .spawn(move || {
            for mut req in server.incoming_requests() {
                let authorized = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Authorization"))
                    .is_some_and(|h| h.value.as_str() == format!("Bearer {token}"));
                if !authorized {
                    let _ = req.respond(tiny_http::Response::empty(401));
                    continue;
                }
                if req.method() != &tiny_http::Method::Post {
                    let _ = req.respond(tiny_http::Response::empty(405));
                    continue;
                }
                let mut body = String::new();
                if req.as_reader().take(4 * 1024 * 1024).read_to_string(&mut body).is_err() {
                    let _ = req.respond(tiny_http::Response::empty(400));
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(&body) else {
                    // JSON-RPC parse error.
                    let err = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}});
                    let r = tiny_http::Response::from_string(err.to_string())
                        .with_status_code(400)
                        .with_header("Content-Type: application/json".parse::<tiny_http::Header>().unwrap());
                    let _ = req.respond(r);
                    continue;
                };
                match handle(&msg, &calls) {
                    Some(resp) => {
                        let r = tiny_http::Response::from_string(resp.to_string())
                            .with_header("Content-Type: application/json".parse::<tiny_http::Header>().unwrap());
                        let _ = req.respond(r);
                    }
                    None => {
                        let _ = req.respond(tiny_http::Response::empty(202));
                    }
                }
            }
        })
        .context("spawning MCP thread")?;
    log::info!("MCP server on {}", info.url);
    Ok(info)
}

/// JSON-RPC dispatch.  Returns None for notifications.
pub(crate) fn handle(msg: &Value, calls: &futures::channel::mpsc::UnboundedSender<ToolCall>) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "twinhaus", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Twinhaus home tools. Read once, batch every edit into one home_apply call, keep replies short."
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tool_list()),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
            let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
            if !TOOLS.contains(&name.as_str()) {
                Err((-32602, format!("unknown tool {name}")))
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                if calls.unbounded_send(ToolCall { name, args, reply: tx }).is_err() {
                    Err((-32603, "Twinhaus is closing".into()))
                } else {
                    match rx.recv_timeout(Duration::from_secs(30)) {
                        Ok(r) => Ok(json!({"content": [{"type": "text", "text": r.text}], "isError": r.is_error})),
                        Err(_) => Err((-32603, "timed out waiting for the app".into())),
                    }
                }
            }
        }
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    })
}

/// `twinhaus mcp`: stdio <-> loopback bridge so Claude Code, Codex, Cursor and
/// other MCP clients can drive a running Twinhaus.
pub fn stdio_bridge() -> Result<()> {
    use std::io::{BufRead, Write};
    let path = crate::app::data_dir().join("mcp.json");
    let text = std::fs::read_to_string(&path).context("Twinhaus is not running (no mcp.json); start the app first")?;
    let d: Value = serde_json::from_str(&text)?;
    let url = d["url"].as_str().context("bad mcp.json")?.to_string();
    let token = d["token"].as_str().context("bad mcp.json")?.to_string();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().into();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = agent
            .post(&url)
            .header("Authorization", &format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .send(&line);
        match resp {
            Ok(r) if r.status().as_u16() == 202 => {}
            Ok(mut r) => {
                let body = r.body_mut().read_to_string().unwrap_or_default();
                if !body.is_empty() {
                    writeln!(out, "{body}")?;
                    out.flush()?;
                }
            }
            Err(e) => {
                let id = serde_json::from_str::<Value>(&line).ok().and_then(|v| v.get("id").cloned());
                if let Some(id) = id {
                    writeln!(out, "{}", json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": e.to_string()}}))?;
                    out.flush()?;
                }
            }
        }
    }
    Ok(())
}
