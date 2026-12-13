use crate::core::ftp::FtpEntry;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const CHUNK: usize = 32 * 1024;
const MAX_PACKET: usize = 256 * 1024;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const EOF: u32 = 1;

type Result<T> = std::result::Result<T, String>;

/// SFTP v3 over a single system OpenSSH subsystem channel.
pub struct SftpSession {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    request_id: u32,
    pub cwd: String,
}

impl SftpSession {
    pub fn connect(host: &str, port: u16, user: &str, identity: &str) -> Result<Self> {
        let host = host.trim();
        let user = user.trim();
        if host.is_empty() || user.is_empty() || host.contains('@') {
            return Err("Enter the SSH host and username in separate fields.".into());
        }

        let mut ssh = Command::new("/usr/bin/ssh");
        ssh.args([
            "-T",
            "-s",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=10",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=3",
            "-oClearAllForwardings=yes",
            "-oControlPath=none",
            "-p",
            &port.to_string(),
            "-l",
            user,
        ]);
        if !identity.trim().is_empty() {
            ssh.arg("-i").arg(identity.trim());
        }
        ssh.args(["--", host, "sftp"]);

        Self::start(ssh).map_err(|error| {
            format!("SFTP connection failed. Check the SSH key, known_hosts, and server settings. {error}")
        })
    }

    fn start(mut command: Command) -> Result<Self> {
        // Drain diagnostics so SSH cannot block if its stderr pipe fills.
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let diagnostics = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let errors = diagnostics.clone();
        std::thread::spawn(move || {
            let mut buf = [0; 1024];
            while let Ok(n @ 1..) = stderr.read(&mut buf) {
                let mut log = errors.lock().unwrap();
                if log.len() < 4096 {
                    log.extend_from_slice(&buf[..n]);
                }
            }
        });
        let mut session = Self {
            child,
            input,
            output,
            request_id: 0,
            cwd: String::new(),
        };
        let init = (|| {
            session.send(&[1, 0, 0, 0, 3])?;
            let version = session.receive()?;
            let mut frame = version.as_slice();
            if take(&mut frame, 1)? != [2] || take_u32(&mut frame)? != 3 {
                return Err("Expected SFTP protocol version 3.".into());
            }
            session.cwd = session.realpath(".")?;
            Ok(())
        })();
        match init {
            Ok(()) => Ok(session),
            Err(error) => {
                let log = diagnostics.lock().unwrap();
                let details = String::from_utf8_lossy(&log);
                if details.trim().is_empty() {
                    Err(error)
                } else {
                    Err(format!("{error} {}", details.trim()))
                }
            }
        }
    }

    fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.input
            .write_all(&(packet.len() as u32).to_be_bytes())
            .and_then(|_| self.input.write_all(packet))
            .map_err(|e| format!("Write SFTP packet: {e}"))
    }

    fn receive(&mut self) -> Result<Vec<u8>> {
        let mut len = [0; 4];
        self.output
            .read_exact(&mut len)
            .map_err(|e| format!("Read SFTP packet: {e}"))?;
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 || len > MAX_PACKET {
            return Err("Invalid SFTP packet length.".into());
        }
        let mut packet = vec![0; len];
        self.output
            .read_exact(&mut packet)
            .map_err(|e| format!("Read SFTP packet: {e}"))?;
        Ok(packet)
    }

    fn request(&mut self, command: u8, payload: Vec<u8>) -> Result<(u8, Vec<u8>)> {
        self.request_id = self.request_id.wrapping_add(1);
        let mut packet = Vec::with_capacity(payload.len() + 5);
        packet.push(command);
        put_u32(&mut packet, self.request_id);
        packet.extend(payload);
        self.send(&packet)?;
        let response = self.receive()?;
        let mut frame = response.as_slice();
        let kind = take(&mut frame, 1)?[0];
        if take_u32(&mut frame)? != self.request_id {
            return Err("Unexpected SFTP response ID.".into());
        }
        Ok((kind, frame.to_vec()))
    }

    fn expect(&mut self, command: u8, payload: Vec<u8>, expected: u8) -> Result<Vec<u8>> {
        let (kind, bytes) = self.request(command, payload)?;
        if kind == expected {
            if kind == STATUS {
                status(&bytes, 0)?;
            }
            Ok(bytes)
        } else if kind == STATUS {
            Err(status_error(&bytes))
        } else {
            Err(format!("Unexpected SFTP response type {kind}."))
        }
    }

    fn absolute(&self, path: &str) -> String {
        if path.starts_with('/') {
            path.into()
        } else {
            format!("{}/{}", self.cwd.trim_end_matches('/'), path)
        }
    }

    fn realpath(&mut self, path: &str) -> Result<String> {
        let reply = self.expect(16, encoded(path.as_bytes()), NAME)?;
        let mut data = reply.as_slice();
        if take_u32(&mut data)? != 1 {
            return Err("Invalid SFTP canonical path response.".into());
        }
        let path = std::str::from_utf8(take_string(&mut data)?).map_err(|e| e.to_string())?;
        if !path.starts_with('/') {
            return Err("The server returned a relative SFTP working directory.".into());
        }
        Ok(path.into())
    }

    pub fn change_dir(&mut self, path: &str) -> Result<()> {
        let target = self.realpath(&self.absolute(path))?;
        let handle = self.open_handle(11, encoded(target.as_bytes()))?;
        self.close(&handle)?;
        self.cwd = target;
        Ok(())
    }

    pub fn list_current(&mut self) -> Result<Vec<FtpEntry>> {
        let handle = self.open_handle(11, encoded(self.cwd.as_bytes()))?;
        let result: Result<_> = (|| {
            let mut entries = Vec::new();
            loop {
                let (kind, reply) = self.request(12, encoded(&handle))?;
                if kind == STATUS {
                    status(&reply, EOF)?;
                    break;
                }
                if kind != NAME {
                    return Err("Expected an SFTP directory listing.".into());
                }
                let mut data = reply.as_slice();
                let count = take_u32(&mut data)?;
                if count == 0 {
                    return Err("The server returned an empty SFTP listing packet.".into());
                }
                for _ in 0..count {
                    let name = take_string(&mut data)?;
                    let _long_name = take_string(&mut data)?;
                    let (size, mode) = attributes(&mut data)?;
                    if let Ok(name) = std::str::from_utf8(name) {
                        if !matches!(name, "." | ".." | "") && !name.contains(['/', '\0']) {
                            entries.push(FtpEntry {
                                name: name.into(),
                                size,
                                is_dir: mode & 0o170000 == 0o040000,
                            });
                        }
                    }
                }
            }
            entries.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
            Ok(entries)
        })();
        let close = self.close(&handle);
        let entries = result?;
        close?;
        Ok(entries)
    }

    fn open_handle(&mut self, command: u8, payload: Vec<u8>) -> Result<Vec<u8>> {
        let reply = self.expect(command, payload, HANDLE)?;
        Ok(take_string(&mut reply.as_slice())?.to_vec())
    }

    fn open_file(&mut self, name: &str, flags: u32) -> Result<Vec<u8>> {
        let mut payload = encoded(self.absolute(name).as_bytes());
        put_u32(&mut payload, flags);
        put_u32(&mut payload, 0); // No requested attributes.
        self.open_handle(3, payload)
    }

    fn close(&mut self, handle: &[u8]) -> Result<()> {
        self.expect(4, encoded(handle), STATUS).map(|_| ())
    }

    pub fn download(&mut self, name: &str, file: &mut File) -> Result<u64> {
        let handle = self.open_file(name, 1)?; // READ
        let result: Result<_> = (|| {
            let mut offset = 0u64;
            loop {
                let mut payload = encoded(&handle);
                payload.extend(offset.to_be_bytes());
                put_u32(&mut payload, CHUNK as u32);
                let (kind, reply) = self.request(5, payload)?;
                if kind == STATUS {
                    status(&reply, EOF)?;
                    return Ok(offset);
                }
                if kind != DATA {
                    return Err("Expected an SFTP data packet.".into());
                }
                let bytes = take_string(&mut reply.as_slice())?;
                if bytes.is_empty() || bytes.len() > CHUNK {
                    return Err("Invalid SFTP data length.".into());
                }
                file.write_all(bytes).map_err(|e| e.to_string())?;
                offset += bytes.len() as u64;
            }
        })();
        let close = self.close(&handle);
        let count = result?;
        close?;
        Ok(count)
    }

    pub fn upload(&mut self, local: &Path, name: &str) -> Result<u64> {
        let mut file = File::open(local).map_err(|e| e.to_string())?;
        let handle = self.open_file(name, 2 | 8 | 32)?; // WRITE | CREAT | EXCL
        let result: Result<_> = (|| {
            let mut offset = 0u64;
            let mut buf = [0; CHUNK];
            loop {
                let count = file.read(&mut buf).map_err(|e| e.to_string())?;
                if count == 0 {
                    return Ok(offset);
                }
                let mut payload = encoded(&handle);
                payload.extend(offset.to_be_bytes());
                put_string(&mut payload, &buf[..count]);
                self.expect(6, payload, STATUS)?;
                offset += count as u64;
            }
        })();
        let close = self.close(&handle);
        match (result, close) {
            (Ok(count), Ok(())) => Ok(count),
            (Err(error), _) | (_, Err(error)) => {
                let _ = self.delete_file(name);
                Err(error)
            }
        }
    }

    pub fn make_dir(&mut self, name: &str) -> Result<()> {
        let mut payload = encoded(self.absolute(name).as_bytes());
        put_u32(&mut payload, 0);
        self.expect(14, payload, STATUS).map(|_| ())
    }

    pub fn remove_dir(&mut self, name: &str) -> Result<()> {
        self.expect(15, encoded(self.absolute(name).as_bytes()), STATUS)
            .map(|_| ())
    }

    pub fn delete_file(&mut self, name: &str) -> Result<()> {
        self.expect(13, encoded(self.absolute(name).as_bytes()), STATUS)
            .map(|_| ())
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let mut payload = encoded(self.absolute(from).as_bytes());
        put_string(&mut payload, self.absolute(to).as_bytes());
        self.expect(18, payload, STATUS).map(|_| ())
    }
}

impl Drop for SftpSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_be_bytes());
}

fn put_string(out: &mut Vec<u8>, value: &[u8]) {
    put_u32(out, value.len() as u32);
    out.extend_from_slice(value);
}

fn encoded(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len() + 4);
    put_string(&mut out, value);
    out
}

fn take<'a>(data: &mut &'a [u8], num: usize) -> Result<&'a [u8]> {
    if num > data.len() {
        return Err("Truncated SFTP packet.".into());
    }
    let (value, rest) = data.split_at(num);
    *data = rest;
    Ok(value)
}

fn take_u32(data: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(take(data, 4)?.try_into().unwrap()))
}

fn take_string<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = take_u32(data)? as usize;
    take(data, len)
}

fn status(data: &[u8], expected: u32) -> Result<()> {
    if take_u32(&mut &data[..])? == expected {
        Ok(())
    } else {
        Err(status_error(data))
    }
}

fn status_error(mut data: &[u8]) -> String {
    let code = take_u32(&mut data).unwrap_or(u32::MAX);
    let message = take_string(&mut data).unwrap_or_default();
    format!("SFTP status {code}: {}", String::from_utf8_lossy(message))
}

fn attributes(data: &mut &[u8]) -> Result<(u64, u32)> {
    let flags = take_u32(data)?;
    let size = if flags & 1 != 0 {
        u64::from_be_bytes(take(data, 8)?.try_into().unwrap())
    } else {
        0
    };
    if flags & 2 != 0 {
        take(data, 8)?; // UID and GID.
    }
    let mode = if flags & 4 != 0 { take_u32(data)? } else { 0 };
    if flags & 8 != 0 {
        take(data, 8)?; // Access and modification times.
    }
    if flags & 0x8000_0000 != 0 {
        for _ in 0..take_u32(data)? {
            take_string(data)?;
            take_string(data)?;
        }
    }
    Ok((size, mode))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn browses_and_transfers_with_openssh_subsystem() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let output = dir.path().join("output");
        let contents = vec![42; CHUNK * 3 + 11];
        fs::write(&source, &contents).unwrap();
        let mut server = Command::new("/usr/libexec/sftp-server");
        server.current_dir(dir.path());
        let mut session = SftpSession::start(server).unwrap();

        session.make_dir("공유 폴더").unwrap();
        assert!(session
            .list_current()
            .unwrap()
            .iter()
            .any(|entry| entry.is_dir && entry.name == "공유 폴더"));
        session.change_dir("공유 폴더").unwrap();
        assert_eq!(
            session.upload(&source, "sample [1].bin").unwrap(),
            contents.len() as u64
        );
        assert!(session.upload(&source, "sample [1].bin").is_err());
        session.rename("sample [1].bin", "new name.bin").unwrap();
        let mut file = File::create(&output).unwrap();
        assert_eq!(
            session.download("new name.bin", &mut file).unwrap(),
            contents.len() as u64
        );
        assert_eq!(fs::read(output).unwrap(), contents);
        session.delete_file("new name.bin").unwrap();
        assert!(session.list_current().unwrap().is_empty());
        session.change_dir("..").unwrap();
        session.remove_dir("공유 폴더").unwrap();
    }
}
