use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

use calloop::channel::Sender;

use crate::AppEvent;

const IO_TIMEOUT: Duration = Duration::from_millis(800);

pub fn send(command: &str) -> std::io::Result<String> {
    let path = crate::config::ipc_socket();
    let mut stream = UnixStream::connect(&path)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(command.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    Ok(response.trim().to_string())
}

fn ensure_private_parent(path: &std::path::Path) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if !parent.exists() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(parent)?;
    }
    let meta = std::fs::symlink_metadata(parent)?;
    if !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "IPC socket parent is not a directory",
        ));
    }
    if meta.uid() != crate::config::uid() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "IPC socket parent is owned by another user",
        ));
    }
    if meta.mode() & 0o077 != 0 {
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub fn start(tx: Sender<AppEvent>) -> std::io::Result<()> {
    let path = crate::config::ipc_socket();
    ensure_private_parent(&path)?;
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "IPC socket path is occupied by a non-socket file",
                ));
            }
            // If another instance answers, keep it and bail out; otherwise
            // remove a stale socket left behind by a crash.
            if UnixStream::connect(&path).is_ok() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "another halo instance is running",
                ));
            }
            let _ = std::fs::remove_file(&path);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let listener = UnixListener::bind(&path)?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    std::thread::Builder::new()
        .name("ipc".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                // A connected client must not be able to wedge the accept loop.
                let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                let mut buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                let command = String::from_utf8_lossy(&buf[..n]).trim().to_string();
                if command.is_empty() {
                    let _ = stream.write_all(b"error: empty command\n");
                    continue;
                }
                let _ = tx.send(AppEvent::Ipc(command));
                let _ = stream.write_all(b"ok\n");
            }
        })
        .ok();
    Ok(())
}
