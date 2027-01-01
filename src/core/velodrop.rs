//! VeloDrop LAN file-transfer integration.
//!
//! VeloDrop (<https://github.com/sleekhan/velodrop>) is a separate app that
//! discovers nearby devices over mDNS. Its daemon publishes file-based IPC
//! state under `~/.velodrop/` (`peers.json`, `pending/<id>.json`,
//! `daemon.json`, `config.json`) and the `velodrop` CLI performs sends and
//! daemon control. This module mirrors that on-disk contract so VeloCommand
//! can list peers, approve incoming transfers, and shell out to the CLI for
//! sends — without duplicating the mDNS/transfer protocol.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default VeloDrop listening port (matches velodrop-core).
pub const DEFAULT_PORT: u16 = 53317;

/// One nearby device as published in `~/.velodrop/peers.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PeerInfo {
    pub name: String,
    pub host: String,
    pub addrs: Vec<String>,
    pub port: u16,
    pub os: String,
    pub version: String,
    pub last_seen: u64,
}

/// One file inside a pending incoming transfer (`pending/<id>.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PendingFile {
    pub rel_path: String,
    pub size: u64,
    pub sha256: String,
}

/// An incoming transfer waiting for the user's decision.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PendingRequest {
    pub id: String,
    pub from_name: String,
    pub from_addr: String,
    pub files: Vec<PendingFile>,
    pub total_bytes: u64,
    pub received_at: u64,
}

/// Written by the running daemon (`daemon.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonInfo {
    pub pid: u32,
    pub port: u16,
    pub device_name: String,
    pub started_at: u64,
}

/// This device's VeloDrop configuration (`config.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VeloDropConfig {
    pub device_name: String,
    pub downloads_dir: String,
    pub port: u16,
    pub auto_accept: bool,
}

impl Default for VeloDropConfig {
    fn default() -> Self {
        Self {
            device_name: String::new(),
            downloads_dir: String::new(),
            port: DEFAULT_PORT,
            auto_accept: false,
        }
    }
}

/// Liveness of the VeloDrop daemon as reported by `daemon.json`.
#[derive(Debug, Clone)]
pub struct DaemonStatus {
    pub running: bool,
    /// A `daemon.json` exists but its pid is not alive.
    pub stale: bool,
    pub pid: Option<u32>,
    pub port: u16,
    pub device_name: String,
}

impl Default for DaemonStatus {
    fn default() -> Self {
        Self {
            running: false,
            stale: false,
            pid: None,
            port: DEFAULT_PORT,
            device_name: String::new(),
        }
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Resolve the VeloDrop state directory: `$VELODROP_HOME` or `~/.velodrop`.
pub fn resolve_home(env_home: Option<String>, home_dir: Option<PathBuf>) -> PathBuf {
    if let Some(home) = env_home.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(home);
    }
    match home_dir {
        Some(home) => home.join(".velodrop"),
        None => PathBuf::from(".velodrop"),
    }
}

pub fn velodrop_home() -> PathBuf {
    resolve_home(std::env::var("VELODROP_HOME").ok(), dirs::home_dir())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn read_peers(home: &Path) -> Vec<PeerInfo> {
    read_json(&home.join("peers.json")).unwrap_or_default()
}

pub fn read_pending(home: &Path) -> Vec<PendingRequest> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(home.join("pending")) {
        for entry in entries.flatten() {
            if let Some(req) = read_json::<PendingRequest>(&entry.path()) {
                if valid_id(&req.id) {
                    out.push(req);
                }
            }
        }
    }
    out.sort_by_key(|r| r.received_at);
    out
}

pub fn read_config(home: &Path) -> VeloDropConfig {
    read_json(&home.join("config.json")).unwrap_or_default()
}

pub fn read_daemon_info(home: &Path) -> Option<DaemonInfo> {
    read_json(&home.join("daemon.json"))
}

/// Where incoming VeloDrop files land on this Mac.
pub fn received_dir(home: &Path, config: &VeloDropConfig) -> PathBuf {
    let dir = config.downloads_dir.trim();
    if dir.is_empty() {
        home.join("downloads")
    } else {
        PathBuf::from(dir)
    }
}

pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if pid == 0 {
            return false;
        }
        // pid_t is i32; absurd values wrap negative and fail with EINVAL.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

pub fn daemon_status(home: &Path) -> DaemonStatus {
    match read_daemon_info(home) {
        Some(info) => {
            let running = pid_alive(info.pid);
            DaemonStatus {
                running,
                stale: !running,
                pid: Some(info.pid),
                port: if info.port == 0 {
                    DEFAULT_PORT
                } else {
                    info.port
                },
                device_name: info.device_name,
            }
        }
        None => DaemonStatus::default(),
    }
}

/// A peer counts as fresh for a few minutes after it was last seen; the
/// daemon rewrites `peers.json` continuously while it runs.
pub fn peer_is_fresh(peer: &PeerInfo, now: u64) -> bool {
    peer.last_seen > 0 && now.saturating_sub(peer.last_seen) <= 300
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id != "." && id != ".." && !id.contains(['/', '\\', '\0'])
}

/// Write `decisions/<id>.json` atomically — the exact file the VeloDrop
/// daemon polls to learn whether the user accepted a transfer.
pub fn write_decision(home: &Path, id: &str, accept: bool) -> std::io::Result<PathBuf> {
    if !valid_id(id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid transfer id: {id:?}"),
        ));
    }
    let dir = home.join("decisions");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{id}.json"));
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::json!({ "accept": accept }).to_string();
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Locate the `velodrop` CLI. A configured path wins (existing file, or an
/// explicit path containing a separator so misconfiguration is reported by
/// the spawn error); otherwise `PATH`, then the bundled copy inside
/// `VeloDrop.app`, then `~/Applications/VeloDrop.app`.
pub fn find_cli(configured: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "velodrop.exe"
    } else {
        "velodrop"
    };
    find_cli_in(
        configured,
        std::env::var_os("PATH"),
        dirs::home_dir(),
        Path::new("/Applications"),
        exe_name,
    )
}

pub fn find_cli_in(
    configured: &str,
    path_env: Option<std::ffi::OsString>,
    home_dir: Option<PathBuf>,
    apps_dir: &Path,
    exe_name: &str,
) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        if path.is_file() || configured.contains(['/', '\\']) {
            return Some(path);
        }
        // A bare name: fall through to the PATH search below.
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let mut candidates = vec![apps_dir
        .join("VeloDrop.app")
        .join("Contents")
        .join("Resources")
        .join(exe_name)];
    if let Some(home) = home_dir {
        candidates.push(
            home.join("Applications")
                .join("VeloDrop.app")
                .join("Contents")
                .join("Resources")
                .join(exe_name),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Run the VeloDrop CLI and combine its output into one human-readable
/// string. The CLI's own messages (including the daemon's) are shown as-is.
pub fn run_cli(cli: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new(cli)
        .args(args)
        .output()
        .map_err(|e| format!("Failed to run {}: {e}", cli.display()))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let err = String::from_utf8_lossy(&output.stderr);
    if !err.trim().is_empty() {
        if !text.trim().is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    let text = text.trim().to_string();
    if output.status.success() {
        Ok(text)
    } else if text.is_empty() {
        Err(format!("{} exited with {}", cli.display(), output.status))
    } else {
        Err(text)
    }
}

/// Send files/folders to a device name, hostname, or `ip:port` target via
/// `velodrop send <target> <paths...>`.
pub fn send_files(cli: &Path, target: &str, paths: &[PathBuf]) -> Result<String, String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("Choose a recipient device first.".to_string());
    }
    if paths.is_empty() {
        return Err("Select files to send first.".to_string());
    }
    for path in paths {
        if !path.exists() {
            return Err(format!("Not found: {}", path.display()));
        }
    }
    let mut args: Vec<&str> = vec!["send", target];
    let path_strs: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    args.extend(path_strs.iter().map(String::as_str));
    run_cli(cli, &args)
}

/// Start (`true`) or stop (`false`) the VeloDrop background daemon.
pub fn daemon_action(cli: &Path, start: bool) -> Result<String, String> {
    run_cli(cli, &["daemon", if start { "start" } else { "stop" }])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_json<T: Serialize>(path: &Path, value: &T) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
    }

    #[test]
    fn home_resolution_prefers_env_then_dots_velodrop() {
        assert_eq!(
            resolve_home(Some("/tmp/vd".into()), Some(PathBuf::from("/Users/a"))),
            PathBuf::from("/tmp/vd")
        );
        assert_eq!(
            resolve_home(Some("  ".into()), Some(PathBuf::from("/Users/a"))),
            PathBuf::from("/Users/a/.velodrop")
        );
        assert_eq!(resolve_home(None, None), PathBuf::from(".velodrop"));
    }

    #[test]
    fn peers_pending_and_config_roundtrip_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".velodrop");
        write_json(
            &home.join("peers.json"),
            &vec![PeerInfo {
                name: "Studio Mac".into(),
                host: "studio.local".into(),
                addrs: vec!["192.168.1.20".into()],
                port: 53317,
                os: "macos".into(),
                version: "1.0".into(),
                last_seen: 100,
            }],
        );
        write_json(
            &home.join("pending").join("abc123.json"),
            &serde_json::json!({
                "id": "abc123", "from_name": "Phone", "from_addr": "192.168.1.9:4000",
                "files": [{"rel_path": "a.txt", "size": 3, "sha256": "x"}],
                "total_bytes": 3, "received_at": 42
            }),
        );
        write_json(
            &home.join("config.json"),
            &serde_json::json!({
                "device_name": "My Mac", "downloads_dir": "/tmp/dl",
                "port": 53317, "auto_accept": false, "approval_timeout_secs": 120
            }),
        );

        let peers = read_peers(&home);
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].name, "Studio Mac");
        assert!(peer_is_fresh(&peers[0], 200));
        assert!(!peer_is_fresh(&peers[0], 1000));

        let pending = read_pending(&home);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].files[0].rel_path, "a.txt");
        assert_eq!(pending[0].total_bytes, 3);

        let cfg = read_config(&home);
        assert_eq!(received_dir(&home, &cfg), PathBuf::from("/tmp/dl"));
        assert_eq!(
            received_dir(&home, &VeloDropConfig::default()),
            home.join("downloads")
        );
    }

    #[test]
    fn decision_write_is_atomic_and_rejects_traversal_ids() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = write_decision(home, "abc-1", true).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["accept"], serde_json::json!(true));
        assert!(write_decision(home, "../evil", true).is_err());
        assert!(write_decision(home, "", true).is_err());
        assert!(write_decision(home, "a/b", false).is_err());
    }

    #[test]
    fn daemon_status_detects_own_pid_and_stale_pid() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        write_json(
            &home.join("daemon.json"),
            &serde_json::json!({
                "pid": std::process::id(), "port": 53317,
                "device_name": "My Mac", "started_at": 1
            }),
        );
        let status = daemon_status(home);
        assert!(status.running);
        assert!(!status.stale);
        assert_eq!(status.device_name, "My Mac");

        write_json(
            &home.join("daemon.json"),
            &serde_json::json!({
                "pid": 4194303, "port": 53317,
                "device_name": "My Mac", "started_at": 1
            }),
        );
        let status = daemon_status(home);
        assert!(!status.running);
        assert!(status.stale);
    }

    #[test]
    fn find_cli_uses_configured_path_then_path_then_app_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("velodrop");
        std::fs::write(&bin, b"#!").unwrap();
        let missing_apps = dir.path().join("no-applications");

        // Explicit existing path wins.
        assert_eq!(
            find_cli_in(bin.to_str().unwrap(), None, None, &missing_apps, "velodrop"),
            Some(bin.clone())
        );
        // Explicit missing path is returned so the spawn error names it.
        let missing = dir.path().join("gone").join("velodrop");
        assert_eq!(
            find_cli_in(
                missing.to_str().unwrap(),
                None,
                None,
                &missing_apps,
                "velodrop"
            ),
            Some(missing)
        );
        // PATH lookup for a bare name.
        let path_env = std::env::join_paths([dir.path().to_path_buf()]).unwrap();
        assert_eq!(
            find_cli_in("velodrop", Some(path_env), None, &missing_apps, "velodrop"),
            Some(bin.clone())
        );
        // Bundled CLI inside VeloDrop.app.
        let resources = missing_apps
            .join("VeloDrop.app")
            .join("Contents")
            .join("Resources");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(resources.join("velodrop"), b"#!").unwrap();
        assert_eq!(
            find_cli_in("", None, None, &missing_apps, "velodrop"),
            Some(resources.join("velodrop"))
        );
        // Nothing anywhere.
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(find_cli_in("", None, None, &empty, "velodrop"), None);
    }

    #[test]
    fn send_validation_runs_before_spawning() {
        let cli = PathBuf::from("/definitely/not/here/velodrop");
        assert!(send_files(&cli, "", &[PathBuf::from("/tmp")]).is_err());
        assert!(send_files(&cli, "peer", &[]).is_err());
        let err = send_files(&cli, "peer", &[PathBuf::from("/no/such/file")]).unwrap_err();
        assert!(err.contains("Not found"), "{err}");
    }
}
