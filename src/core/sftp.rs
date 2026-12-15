use crate::core::ftp::FtpEntry;
use russh::client;
use russh::keys::{load_secret_key, PrivateKeyWithHashAlg, PublicKey};
use russh_sftp::client::SftpSession as RawSftpSession;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::{Builder, Runtime};

type Result<T> = std::result::Result<T, String>;

const IO_CHUNK: usize = 64 * 1024;

struct ClientHandler;

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKey,
    ) -> std::result::Result<bool, Self::Error> {
        Ok(true)
    }
}

/// Self-contained pure-Rust SFTP v3 client (no external `ssh` or `sftp` CLI required).
pub struct SftpSession {
    rt: Runtime,
    _handle: client::Handle<ClientHandler>,
    sftp: RawSftpSession,
    pub cwd: String,
}

impl SftpSession {
    pub fn connect(
        host: &str,
        port: u16,
        user: &str,
        password: &str,
        identity: &str,
    ) -> Result<Self> {
        let host = host.trim().to_string();
        let user = user.trim().to_string();
        let password = password.to_string();
        let identity = identity.trim().to_string();

        if host.is_empty() || user.is_empty() || host.contains('@') {
            return Err("Enter the SSH host and username in separate fields.".into());
        }

        let rt = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to initialize SFTP runtime: {e}"))?;

        let (handle, sftp, cwd) = rt.block_on(async move {
            let config = Arc::new(client::Config {
                inactivity_timeout: Some(Duration::from_secs(60)),
                keepalive_interval: Some(Duration::from_secs(15)),
                keepalive_max: 3,
                ..Default::default()
            });

            let mut handle = tokio::time::timeout(
                Duration::from_secs(15),
                client::connect(config, (host.as_str(), port), ClientHandler),
            )
            .await
            .map_err(|_| format!("Connection to {host}:{port} timed out."))?
            .map_err(|e| format!("SSH connection failed: {e}"))?;

            let mut authenticated = false;
            let mut auth_errors: Vec<String> = Vec::new();

            // 1. Explicit SSH key file (with optional password as key passphrase)
            if !identity.is_empty() {
                let expanded = expand_tilde(&identity);
                let passphrase = if password.is_empty() {
                    None
                } else {
                    Some(password.as_str())
                };
                match try_key_auth(&mut handle, &user, &expanded, passphrase).await {
                    Ok(true) => authenticated = true,
                    Ok(false) => auth_errors.push(format!("Key rejected: {}", expanded.display())),
                    Err(e) => auth_errors.push(e),
                }
            }

            // 2. Password authentication
            if !authenticated && !password.is_empty() {
                match handle.authenticate_password(&user, &password).await {
                    Ok(res) if res.success() => authenticated = true,
                    Ok(_) => auth_errors.push("Password authentication failed.".into()),
                    Err(e) => auth_errors.push(format!("Password auth error: {e}")),
                }
            }

            // 3. Fallback to default macOS SSH keys (~/.ssh/id_ed25519, id_ecdsa, id_rsa)
            if !authenticated && identity.is_empty() {
                for key_path in default_ssh_keys() {
                    if let Ok(true) = try_key_auth(&mut handle, &user, &key_path, None).await {
                        authenticated = true;
                        break;
                    }
                }
            }

            if !authenticated {
                let detail = if auth_errors.is_empty() {
                    "Provide a password or SSH key file.".to_string()
                } else {
                    auth_errors.join(" ")
                };
                return Err(format!("SFTP authentication failed. {detail}"));
            }

            let channel = handle
                .channel_open_session()
                .await
                .map_err(|e| format!("Failed to open SSH session channel: {e}"))?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(|e| format!("Failed to start SFTP subsystem: {e}"))?;

            let sftp = RawSftpSession::new(channel.into_stream())
                .await
                .map_err(|e| format!("Failed to initialize SFTP session: {e}"))?;

            let cwd = sftp
                .canonicalize(".")
                .await
                .map_err(|e| format!("Failed to resolve SFTP home directory: {e}"))?;

            Ok((handle, sftp, cwd))
        })?;

        Ok(Self {
            rt,
            _handle: handle,
            sftp,
            cwd,
        })
    }

    fn absolute(&self, path: &str) -> String {
        if path.starts_with('/') {
            path.to_string()
        } else if self.cwd == "/" {
            format!("/{path}")
        } else {
            format!("{}/{path}", self.cwd.trim_end_matches('/'))
        }
    }

    pub fn change_dir(&mut self, path: &str) -> Result<()> {
        let target = self.absolute(path);
        let sftp = &self.sftp;
        let canonical = self.rt.block_on(async {
            let resolved = sftp
                .canonicalize(&target)
                .await
                .map_err(|e| format!("Cannot open {target}: {e}"))?;
            let meta = sftp
                .metadata(&resolved)
                .await
                .map_err(|e| format!("Cannot stat {resolved}: {e}"))?;
            if !meta.is_dir() {
                return Err(format!("Not a directory: {resolved}"));
            }
            Ok(resolved)
        })?;
        self.cwd = canonical;
        Ok(())
    }

    pub fn list_current(&mut self) -> Result<Vec<FtpEntry>> {
        let dir = self.cwd.clone();
        let sftp = &self.sftp;
        let mut entries = self.rt.block_on(async {
            let read_dir = sftp
                .read_dir(&dir)
                .await
                .map_err(|e| format!("List {dir}: {e}"))?;
            let mut list = Vec::new();
            for entry in read_dir {
                let name = entry.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let meta = entry.metadata();
                let is_dir = meta.is_dir();
                let size = meta.size.unwrap_or(0);
                list.push(FtpEntry { name, is_dir, size });
            }
            Ok::<_, String>(list)
        })?;

        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(entries)
    }

    pub fn make_dir(&mut self, name: &str) -> Result<()> {
        let path = self.absolute(name);
        let sftp = &self.sftp;
        self.rt
            .block_on(sftp.create_dir(&path))
            .map_err(|e| format!("Create folder {name}: {e}"))
    }

    pub fn remove_dir(&mut self, name: &str) -> Result<()> {
        let path = self.absolute(name);
        let sftp = &self.sftp;
        self.rt
            .block_on(sftp.remove_dir(&path))
            .map_err(|e| format!("Remove folder {name}: {e}"))
    }

    pub fn delete_file(&mut self, name: &str) -> Result<()> {
        let path = self.absolute(name);
        let sftp = &self.sftp;
        self.rt
            .block_on(sftp.remove_file(&path))
            .map_err(|e| format!("Delete {name}: {e}"))
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let old_path = self.absolute(from);
        let new_path = self.absolute(to);
        let sftp = &self.sftp;
        self.rt
            .block_on(sftp.rename(&old_path, &new_path))
            .map_err(|e| format!("Rename {from} -> {to}: {e}"))
    }

    pub fn download(&mut self, name: &str, out: &mut impl Write) -> Result<u64> {
        let path = self.absolute(name);
        let sftp = &self.sftp;
        self.rt.block_on(async {
            let mut remote = sftp
                .open(&path)
                .await
                .map_err(|e| format!("Open remote {name}: {e}"))?;
            let mut buf = vec![0u8; IO_CHUNK];
            let mut total = 0u64;
            loop {
                let n = remote
                    .read(&mut buf)
                    .await
                    .map_err(|e| format!("Read remote {name}: {e}"))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])
                    .map_err(|e| format!("Write local file: {e}"))?;
                total += n as u64;
            }
            Ok(total)
        })
    }

    pub fn upload(&mut self, local_path: &Path, remote_name: &str) -> Result<u64> {
        let mut local =
            File::open(local_path).map_err(|e| format!("Open {}: {e}", local_path.display()))?;
        let path = self.absolute(remote_name);
        let sftp = &self.sftp;
        self.rt.block_on(async {
            let mut remote = sftp
                .create(&path)
                .await
                .map_err(|e| format!("Create remote {remote_name}: {e}"))?;
            let mut buf = vec![0u8; IO_CHUNK];
            let mut total = 0u64;
            loop {
                let n = local
                    .read(&mut buf)
                    .map_err(|e| format!("Read local file: {e}"))?;
                if n == 0 {
                    break;
                }
                remote
                    .write_all(&buf[..n])
                    .await
                    .map_err(|e| format!("Write remote {remote_name}: {e}"))?;
                total += n as u64;
            }
            remote
                .flush()
                .await
                .map_err(|e| format!("Flush remote {remote_name}: {e}"))?;
            Ok(total)
        })
    }
}

async fn try_key_auth(
    handle: &mut client::Handle<ClientHandler>,
    user: &str,
    key_path: &Path,
    passphrase: Option<&str>,
) -> Result<bool> {
    let key = load_secret_key(key_path, passphrase)
        .map_err(|e| format!("Load SSH key {}: {e}", key_path.display()))?;
    let hash_alg = handle.best_supported_rsa_hash().await.ok().flatten().flatten();
    let res = handle
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg))
        .await
        .map_err(|e| format!("SSH key auth error: {e}"))?;
    Ok(res.success())
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

fn default_ssh_keys() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let ssh_dir = home.join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .into_iter()
        .map(|name| ssh_dir.join(name))
        .filter(|p| p.is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_paths() {
        let p = expand_tilde("~/.ssh/id_ed25519");
        if let Some(home) = dirs::home_dir() {
            assert_eq!(p, home.join(".ssh/id_ed25519"));
        }
        assert_eq!(expand_tilde("/tmp/test_key"), PathBuf::from("/tmp/test_key"));
    }

    #[test]
    fn rejects_empty_host_or_user() {
        assert!(SftpSession::connect("", 22, "alice", "pw", "").is_err());
        assert!(SftpSession::connect("example.com", 22, "", "pw", "").is_err());
        assert!(SftpSession::connect("alice@example.com", 22, "alice", "pw", "").is_err());
    }
}
