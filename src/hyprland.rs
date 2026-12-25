use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use calloop::channel::Sender;
use serde::Deserialize;

use crate::AppEvent;

#[derive(Debug, Clone)]
pub enum HyprEvent {
    Focused(i32),
    Created(i32),
    Destroyed(i32),
    Workspaces(Vec<i32>),
}

#[derive(Deserialize)]
struct WsJson {
    id: i32,
}

fn instance_dir() -> Option<PathBuf> {
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let sig = sig.to_string_lossy();
    if sig.is_empty()
        || !sig
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || sig == "."
        || sig == ".."
    {
        return None;
    }
    let runtime = crate::config::runtime_dir();
    let direct = runtime.join("hypr").join(sig.as_ref());
    if direct.exists() {
        return Some(direct);
    }
    let fallback = PathBuf::from("/tmp/hypr").join(sig.as_ref());
    if fallback.exists() {
        Some(fallback)
    } else {
        None
    }
}

fn send_command(command: &str) -> Option<String> {
    let dir = instance_dir()?;
    let mut stream = UnixStream::connect(dir.join(".socket.sock")).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
    stream
        .write_all(format!("dispatch {command}").as_bytes())
        .ok()?;
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut out = String::new();
    let _ = stream.read_to_string(&mut out);
    Some(out)
}

/// Switch workspace through whichever Hyprland command syntax is active.
/// Lua-configured Hyprland expects `hl.dsp.focus(...)`; older configs use the
/// plain `workspace N` dispatcher.
pub fn focus_workspace(id: i32) {
    let lua = format!("hl.dsp.focus({{workspace={id}}})");
    if send_command(&lua)
        .map(|out| out.trim_start().starts_with("ok"))
        .unwrap_or(false)
    {
        return;
    }
    let _ = send_command(&format!("workspace {id}"));
}

pub fn start(tx: Sender<AppEvent>) {
    std::thread::Builder::new()
        .name("hyprland-events".into())
        .spawn(move || {
            // Initial state, then a long-lived event socket. Reconnect when
            // Hyprland restarts.
            loop {
                let initial = initial_workspaces();
                if let Some(list) = initial {
                    let _ = tx.send(AppEvent::Hypr(HyprEvent::Workspaces(list)));
                }
                if let Some(active) = initial_active() {
                    let _ = tx.send(AppEvent::Hypr(HyprEvent::Focused(active)));
                }
                let Some(dir) = instance_dir() else {
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                };
                let path = dir.join(".socket2.sock");
                let Ok(stream) = UnixStream::connect(&path) else {
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                };
                let reader = BufReader::new(stream);
                for line in reader.lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    parse_event(&line, &tx);
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
        .ok();
}

fn initial_workspaces() -> Option<Vec<i32>> {
    let out = std::process::Command::new("hyprctl")
        .args(["-j", "workspaces"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let mut list: Vec<WsJson> = serde_json::from_slice(&out.stdout).ok()?;
    list.sort_by_key(|w| w.id);
    Some(list.into_iter().map(|w| w.id).collect())
}

fn initial_active() -> Option<i32> {
    let out = std::process::Command::new("hyprctl")
        .args(["-j", "activeworkspace"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice::<WsJson>(&out.stdout).ok().map(|w| w.id)
}

fn parse_event(line: &str, tx: &Sender<AppEvent>) {
    let Some((name, payload)) = line.split_once(">>") else {
        return;
    };
    let send = |event| {
        let _ = tx.send(AppEvent::Hypr(event));
    };
    match name {
        "workspace" => {
            if let Ok(id) = payload.trim().parse() {
                send(HyprEvent::Focused(id));
            }
        }
        "focusedmon" => {
            if let Some(id) = payload.rsplit(',').next().and_then(|s| s.parse().ok()) {
                send(HyprEvent::Focused(id));
            }
        }
        "createworkspace" => {
            let id = payload.split(',').next().unwrap_or("").trim();
            if let Ok(id) = id.parse() {
                send(HyprEvent::Created(id));
            }
        }
        "destroyworkspace" => {
            let id = payload.split(',').next().unwrap_or("").trim();
            if let Ok(id) = id.parse() {
                send(HyprEvent::Destroyed(id));
            }
        }
        "moveworkspace" => {
            if let Some(list) = initial_workspaces() {
                send(HyprEvent::Workspaces(list));
            }
        }
        _ => {}
    }
}
