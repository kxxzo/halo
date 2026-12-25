use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use calloop::channel::Sender;

use crate::AppEvent;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeState {
    pub ready: bool,
    pub volume: f32,
    pub muted: bool,
}

impl Default for VolumeState {
    fn default() -> Self {
        Self {
            ready: false,
            volume: 0.0,
            muted: false,
        }
    }
}

pub fn poll() -> VolumeState {
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output();
    let Ok(out) = out else {
        return VolumeState::default();
    };
    if !out.status.success() {
        return VolumeState::default();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let muted = text.contains("[MUTED]");
    let volume = text
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.5);
    VolumeState {
        ready: true,
        volume,
        muted,
    }
}

enum VolumeCmd {
    Set(f32),
    ToggleMute,
}

static CMD_TX: OnceLock<mpsc::Sender<VolumeCmd>> = OnceLock::new();

pub fn set_volume(value: f32) {
    if let Some(tx) = CMD_TX.get() {
        if value.is_finite() {
            let _ = tx.send(VolumeCmd::Set(value.clamp(0.0, 1.0)));
        }
    }
}

pub fn toggle_mute() {
    if let Some(tx) = CMD_TX.get() {
        let _ = tx.send(VolumeCmd::ToggleMute);
    }
}

fn wpctl(args: &[&str]) {
    let _ = Command::new("wpctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

fn execute_cmds(cmds: &[VolumeCmd]) {
    let mut i = 0;
    while i < cmds.len() {
        match cmds[i] {
            VolumeCmd::Set(value) => {
                // Pointer drags enqueue many values; only the newest consecutive
                // value needs to reach wpctl.
                let mut latest = value;
                i += 1;
                while i < cmds.len() {
                    if let VolumeCmd::Set(v) = cmds[i] {
                        latest = v;
                        i += 1;
                    } else {
                        break;
                    }
                }
                wpctl(&[
                    "set-volume",
                    "@DEFAULT_AUDIO_SINK@",
                    &format!("{latest:.3}"),
                ]);
            }
            VolumeCmd::ToggleMute => {
                wpctl(&["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
                i += 1;
            }
        }
    }
}

pub fn start(tx: Sender<AppEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<VolumeCmd>();
    let _ = CMD_TX.set(cmd_tx);
    std::thread::Builder::new()
        .name("volume-poller".into())
        .spawn(move || {
            let mut last = VolumeState::default();
            let mut next_poll = Instant::now();
            loop {
                let now = Instant::now();
                if next_poll <= now {
                    let next = poll();
                    if next != last {
                        last = next;
                        let _ = tx.send(AppEvent::Volume(next));
                    }
                    next_poll = Instant::now() + Duration::from_millis(400);
                    continue;
                }
                let wait = next_poll.saturating_duration_since(now);
                match cmd_rx.recv_timeout(wait) {
                    Ok(cmd) => {
                        let mut cmds = vec![cmd];
                        while let Ok(c) = cmd_rx.try_recv() {
                            cmds.push(c);
                        }
                        execute_cmds(&cmds);
                        // Reconcile soon after the last command; consecutive
                        // drag updates keep pushing this short deadline out.
                        let soon = Instant::now() + Duration::from_millis(50);
                        if soon < next_poll {
                            next_poll = soon;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {}
                }
            }
        })
        .ok();
}
