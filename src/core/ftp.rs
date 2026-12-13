use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

/// One entry in a remote FTP directory listing.
#[derive(Debug, Clone)]
pub struct FtpEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Minimal blocking FTP client: passive mode, MLSD/LIST browsing, RETR/STOR,
/// directory creation/removal, deletion and rename.
///
/// Plain FTP only (no FTPS); all operations use a 10–30 second socket timeout so
/// an unreachable server cannot hang the UI indefinitely.
pub struct FtpSession {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    peer_ip: IpAddr,
    pub cwd: String,
}

impl FtpSession {
    pub fn connect(host: &str, port: u16, user: &str, password: &str) -> Result<Self, String> {
        let host = host.trim();
        if host.is_empty() {
            return Err("FTP host is empty".to_string());
        }
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("Resolve {}: {}", host, e))?
            .next()
            .ok_or_else(|| format!("Cannot resolve {}", host))?;

        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
            .map_err(|e| format!("Connect {}:{}: {}", host, port, e))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        let peer_ip = stream.peer_addr().map(|a| a.ip()).unwrap_or(addr.ip());
        let writer = stream
            .try_clone()
            .map_err(|e| format!("Clone socket: {}", e))?;
        let reader = BufReader::new(stream);

        let mut session = Self {
            reader,
            writer,
            peer_ip,
            cwd: "/".to_string(),
        };

        session.expect(&[220], "greeting")?;

        let (code, msg) = session.command(&format!("USER {}", user))?;
        match code {
            230 => {}
            331 | 332 => {
                let (code, msg) = session.command(&format!("PASS {}", password))?;
                if code != 230 && code != 202 {
                    return Err(format!("Login failed ({}): {}", code, msg));
                }
            }
            _ => return Err(format!("Login failed ({}): {}", code, msg)),
        }

        session.expect_command("TYPE I", &[200, 250])?;
        // Best-effort UTF-8 negotiation; servers that don't support it just error.
        let _ = session.command("OPTS UTF8 ON");
        let _ = session.refresh_cwd();
        Ok(session)
    }

    fn send(&mut self, line: &str) -> Result<(), String> {
        if line.contains(['\r', '\n', '\0']) {
            return Err("Invalid character in FTP command.".into());
        }
        self.writer
            .write_all(format!("{}\r\n", line).as_bytes())
            .and_then(|_| self.writer.flush())
            .map_err(|e| format!("Send FTP command: {}", e))
    }

    fn read_reply(&mut self) -> Result<(u32, String), String> {
        let mut first = String::new();
        let n = self
            .reader
            .read_line(&mut first)
            .map_err(|e| format!("Read FTP reply: {}", e))?;
        if n == 0 {
            return Err("FTP connection closed by server".to_string());
        }
        if first.len() < 3 {
            return Err(format!("Malformed FTP reply: {}", first.trim()));
        }
        let code: u32 = first
            .get(..3)
            .unwrap_or_default()
            .parse()
            .map_err(|_| format!("Malformed FTP reply: {}", first.trim()))?;
        let multiline = first.as_bytes().get(3) == Some(&b'-');
        let mut text = first.trim_end().to_string();
        if multiline {
            loop {
                let mut line = String::new();
                let n = self
                    .reader
                    .read_line(&mut line)
                    .map_err(|e| format!("Read FTP reply: {}", e))?;
                if n == 0 {
                    break;
                }
                text.push('\n');
                text.push_str(line.trim_end());
                if line.starts_with(&format!("{} ", code)) {
                    break;
                }
            }
        }
        Ok((code, text))
    }

    fn command(&mut self, line: &str) -> Result<(u32, String), String> {
        self.send(line)?;
        self.read_reply()
    }

    fn expect(&mut self, codes: &[u32], what: &str) -> Result<(u32, String), String> {
        let (code, msg) = self.read_reply()?;
        if codes.contains(&code) {
            Ok((code, msg))
        } else {
            Err(format!("{} failed ({}): {}", what, code, msg))
        }
    }

    fn expect_command(&mut self, line: &str, codes: &[u32]) -> Result<String, String> {
        let (code, msg) = self.command(line)?;
        if codes.contains(&code) {
            Ok(msg)
        } else {
            Err(format!("{} failed ({}): {}", line, code, msg))
        }
    }

    fn refresh_cwd(&mut self) -> Result<(), String> {
        let (code, msg) = self.command("PWD")?;
        if code != 257 {
            return Err(format!("PWD failed ({}): {}", code, msg));
        }
        if let Some(start) = msg.find('"') {
            if let Some(end) = msg[start + 1..].find('"') {
                self.cwd = msg[start + 1..start + 1 + end].to_string();
            }
        }
        Ok(())
    }

    fn enter_passive(&mut self) -> Result<TcpStream, String> {
        let (code, reply) = self.command("EPSV")?;
        let port = if code == 229 {
            parse_epsv(&reply).ok_or_else(|| format!("Cannot parse EPSV reply: {reply}"))?
        } else {
            let reply = self.expect_command("PASV", &[227])?;
            parse_pasv(&reply)
                .map(|(_, port)| port)
                .ok_or_else(|| format!("Cannot parse PASV reply: {reply}"))?
        };
        let ip = self.peer_ip;
        let stream = TcpStream::connect_timeout(
            &std::net::SocketAddr::new(ip, port),
            Duration::from_secs(10),
        )
        .map_err(|e| format!("Connect data channel {}:{}: {}", ip, port, e))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(30)))
            .map_err(|e| e.to_string())?;
        Ok(stream)
    }

    fn data_command(&mut self, line: &str) -> Result<Vec<u8>, String> {
        let mut data = self.enter_passive()?;
        let (code, msg) = self.command(line)?;
        if code >= 400 {
            return Err(format!("{} failed ({}): {}", line, code, msg));
        }
        let mut buf = Vec::new();
        data.read_to_end(&mut buf)
            .map_err(|e| format!("Read FTP data: {}", e))?;
        let (code, msg) = self.read_reply()?;
        if code >= 400 {
            return Err(format!("{} transfer failed ({}): {}", line, code, msg));
        }
        Ok(buf)
    }

    pub fn change_dir(&mut self, path: &str) -> Result<(), String> {
        let target = if path.trim().is_empty() { "/" } else { path };
        self.expect_command(&format!("CWD {}", target), &[200, 250])?;
        self.refresh_cwd()
    }

    pub fn go_up(&mut self) -> Result<(), String> {
        self.expect_command("CDUP", &[200, 250])?;
        self.refresh_cwd()
    }

    pub fn list_current(&mut self) -> Result<Vec<FtpEntry>, String> {
        match self.data_command("MLSD") {
            Ok(bytes) => Ok(parse_mlsd(&String::from_utf8_lossy(&bytes))),
            Err(_) => {
                let bytes = self.data_command("LIST")?;
                Ok(parse_list(&String::from_utf8_lossy(&bytes)))
            }
        }
    }

    pub fn download(&mut self, remote_name: &str, local_path: &Path) -> Result<u64, String> {
        let dir = local_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        let copied = self.download_to(remote_name, file.as_file_mut())?;
        file.persist(local_path).map_err(|e| e.to_string())?;
        Ok(copied)
    }

    pub fn download_to(&mut self, remote_name: &str, file: &mut File) -> Result<u64, String> {
        let mut data = self.enter_passive()?;
        let (code, msg) = self.command(&format!("RETR {}", remote_name))?;
        if code >= 400 {
            return Err(format!("RETR {} failed ({}): {}", remote_name, code, msg));
        }
        let copied =
            io::copy(&mut data, file).map_err(|e| format!("Download {}: {}", remote_name, e))?;
        let (code, msg) = self.read_reply()?;
        if code >= 400 {
            return Err(format!("RETR {} failed ({}): {}", remote_name, code, msg));
        }
        Ok(copied)
    }

    pub fn upload(&mut self, local_path: &Path, remote_name: &str) -> Result<u64, String> {
        let mut file =
            File::open(local_path).map_err(|e| format!("Open {}: {}", local_path.display(), e))?;
        let mut data = self.enter_passive()?;
        let (code, msg) = self.command(&format!("STOR {}", remote_name))?;
        if code >= 400 {
            return Err(format!("STOR {} failed ({}): {}", remote_name, code, msg));
        }
        let copied = io::copy(&mut file, &mut data)
            .map_err(|e| format!("Upload {}: {}", local_path.display(), e))?;
        data.flush()
            .map_err(|e| format!("Finish upload {}: {}", remote_name, e))?;
        drop(data);
        let (code, msg) = self.read_reply()?;
        if code >= 400 {
            return Err(format!("STOR {} failed ({}): {}", remote_name, code, msg));
        }
        Ok(copied)
    }

    pub fn make_dir(&mut self, name: &str) -> Result<(), String> {
        self.expect_command(&format!("MKD {}", name), &[257, 200, 250])?;
        Ok(())
    }

    pub fn remove_dir(&mut self, name: &str) -> Result<(), String> {
        self.expect_command(&format!("RMD {}", name), &[200, 250])?;
        Ok(())
    }

    pub fn delete_file(&mut self, name: &str) -> Result<(), String> {
        self.expect_command(&format!("DELE {}", name), &[200, 250])?;
        Ok(())
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.expect_command(&format!("RNFR {}", from), &[350])?;
        self.expect_command(&format!("RNTO {}", to), &[200, 250])?;
        Ok(())
    }
}

impl Drop for FtpSession {
    fn drop(&mut self) {
        // Best-effort QUIT without letting a dead server block the UI teardown.
        let _ = self
            .writer
            .set_write_timeout(Some(Duration::from_millis(250)));
        let _ = self.send("QUIT");
    }
}

fn parse_epsv(reply: &str) -> Option<u16> {
    let (_, field) = reply.split_once('(')?;
    let (field, _) = field.split_once(')')?;
    let delimiter = field.chars().next()?;
    let mut parts = field.split(delimiter);
    if parts.next()? != "" || parts.next()? != "" || parts.next()? != "" {
        return None;
    }
    let port: u16 = parts.next()?.parse().ok()?;
    if port == 0 || parts.next()? != "" || parts.next().is_some() {
        return None;
    }
    Some(port)
}

fn parse_pasv(msg: &str) -> Option<(IpAddr, u16)> {
    let open = msg.find('(')?;
    let close = open + msg[open..].find(')')?;
    let parts: Vec<u8> = msg[open + 1..close]
        .split(',')
        .map(|s| s.trim().parse::<u8>())
        .collect::<Result<_, _>>()
        .ok()?;
    if parts.len() != 6 {
        return None;
    }
    let ip = IpAddr::V4(std::net::Ipv4Addr::new(
        parts[0], parts[1], parts[2], parts[3],
    ));
    let port = u16::from_be_bytes([parts[4], parts[5]]);
    Some((ip, port))
}

/// Parse an `MLSD` listing (`type=dir;size=42; name`).
pub fn parse_mlsd(text: &str) -> Vec<FtpEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let Some((facts, name)) = line.split_once(' ') else {
            continue;
        };
        if name.is_empty() || name == "." || name == ".." {
            continue;
        }
        let mut is_dir = false;
        let mut pseudo_dir = false;
        let mut size = 0u64;
        for fact in facts.split(';') {
            if let Some((key, value)) = fact.split_once('=') {
                match key.to_ascii_lowercase().as_str() {
                    "type" => {
                        let v = value.to_ascii_lowercase();
                        is_dir = v == "dir";
                        pseudo_dir = matches!(v.as_str(), "cdir" | "pdir");
                    }
                    "size" => size = value.parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
        if !pseudo_dir {
            out.push(FtpEntry {
                name: name.to_string(),
                is_dir,
                size,
            });
        }
    }
    out.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase()));
    out
}

/// Parse a traditional Unix `LIST` / `ls -l` listing.
pub fn parse_list(text: &str) -> Vec<FtpEntry> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("total ") {
            continue;
        }

        // Windows IIS style: `04-27-00  09:09PM       <DIR>          name`
        if let Some(pos) = trimmed.find("<DIR>") {
            let name = trimmed[pos + 5..].trim();
            if !name.is_empty() && name != "." && name != ".." {
                out.push(FtpEntry {
                    name: name.to_string(),
                    is_dir: true,
                    size: 0,
                });
            }
            continue;
        }

        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 9 {
            continue;
        }
        let perms = tokens[0];
        if perms.len() < 10 {
            continue;
        }
        let is_dir = perms.starts_with('d');
        let is_link = perms.starts_with('l');
        let size = tokens[4].parse::<u64>().unwrap_or(0);
        let mut name = tokens[8..].join(" ");
        if is_link {
            if let Some((target, _)) = name.split_once(" -> ") {
                name = target.to_string();
            }
        }
        if name.is_empty() || name == "." || name == ".." {
            continue;
        }
        out.push(FtpEntry { name, is_dir, size });
    }
    out.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_mock_ftp() -> (u16, std::thread::JoinHandle<()>) {
        use std::io::Write as _;
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (control, _) = listener.accept().unwrap();
            let mut writer = control.try_clone().unwrap();
            let mut reader = BufReader::new(control);
            let mut data_listener: Option<TcpListener> = None;
            let mut cwd = "/".to_string();

            let reply = |writer: &mut TcpStream, text: &str| {
                let _ = writer.write_all(text.as_bytes());
                let _ = writer.flush();
            };
            reply(&mut writer, "220 mock ftp ready\r\n");

            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let line = line.trim_end().to_string();
                let (cmd, arg) = match line.split_once(' ') {
                    Some((c, a)) => (c.to_ascii_uppercase(), a.to_string()),
                    None => (line.to_ascii_uppercase(), String::new()),
                };
                match cmd.as_str() {
                    "USER" => reply(&mut writer, "331 password required\r\n"),
                    "PASS" => reply(&mut writer, "230 logged in\r\n"),
                    "TYPE" => reply(&mut writer, "200 type set\r\n"),
                    "OPTS" => reply(&mut writer, "200 ok\r\n"),
                    "PWD" => reply(&mut writer, &format!("257 \"{}\"\r\n", cwd)),
                    "CWD" => {
                        cwd = if arg.starts_with('/') {
                            arg.clone()
                        } else if cwd == "/" {
                            format!("/{}", arg)
                        } else {
                            format!("{}/{}", cwd, arg)
                        };
                        reply(&mut writer, "250 cwd ok\r\n");
                    }
                    "CDUP" => {
                        cwd = "/".to_string();
                        reply(&mut writer, "250 cdup ok\r\n");
                    }
                    "PASV" => {
                        let l = TcpListener::bind("127.0.0.1:0").unwrap();
                        let p = l.local_addr().unwrap().port();
                        data_listener = Some(l);
                        reply(
                            &mut writer,
                            &format!(
                                "227 Entering Passive Mode (127,0,0,1,{},{})\r\n",
                                p / 256,
                                p % 256
                            ),
                        );
                    }
                    "MLSD" | "LIST" => {
                        reply(&mut writer, "150 opening data\r\n");
                        if let Some(l) = data_listener.take() {
                            if let Ok((mut data, _)) = l.accept() {
                                if cmd == "MLSD" {
                                    let _ = data.write_all(
                                        b"type=dir;size=0; docs\r\ntype=file;size=5; a.txt\r\n",
                                    );
                                } else {
                                    let _ = data
                                        .write_all(b"drwxr-xr-x 2 u g 0 Jan 1 00:00 docs\r\n-rw-r--r-- 1 u g 5 Jan 1 00:00 a.txt\r\n");
                                }
                            }
                        }
                        reply(&mut writer, "226 done\r\n");
                    }
                    "RETR" => {
                        reply(&mut writer, "150 sending\r\n");
                        if let Some(l) = data_listener.take() {
                            if let Ok((mut data, _)) = l.accept() {
                                let _ = data.write_all(b"hello");
                            }
                        }
                        reply(&mut writer, "226 transfer complete\r\n");
                    }
                    "STOR" => {
                        reply(&mut writer, "150 receiving\r\n");
                        if let Some(l) = data_listener.take() {
                            if let Ok((mut data, _)) = l.accept() {
                                let mut buf = Vec::new();
                                let _ = data.read_to_end(&mut buf);
                            }
                        }
                        reply(&mut writer, "226 transfer complete\r\n");
                    }
                    "MKD" => reply(&mut writer, "257 created\r\n"),
                    "RMD" | "DELE" => reply(&mut writer, "250 removed\r\n"),
                    "RNFR" => reply(&mut writer, "350 ready for destination\r\n"),
                    "RNTO" => reply(&mut writer, "250 renamed\r\n"),
                    "QUIT" => {
                        reply(&mut writer, "221 bye\r\n");
                        break;
                    }
                    _ => reply(&mut writer, "500 unsupported\r\n"),
                }
            }
        });
        (port, handle)
    }

    #[test]
    fn connects_lists_transfers_and_manages_files() {
        let (port, handle) = spawn_mock_ftp();
        let mut session = FtpSession::connect("127.0.0.1", port, "user", "pass").unwrap();

        let entries = session.list_current().unwrap();
        assert!(entries.iter().any(|e| e.name == "docs" && e.is_dir));
        assert!(entries.iter().any(|e| e.name == "a.txt" && !e.is_dir));

        session.change_dir("docs").unwrap();
        assert_eq!(session.cwd, "/docs");

        let base =
            std::env::temp_dir().join(format!("velocommand_ftp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let local = base.join("a.txt");
        let n = session.download("a.txt", &local).unwrap();
        assert_eq!(n, 5);
        assert_eq!(std::fs::read(&local).unwrap(), b"hello");

        let upload = base.join("up.bin");
        std::fs::write(&upload, b"uploaded").unwrap();
        session.upload(&upload, "up.bin").unwrap();
        session.rename("up.bin", "renamed.bin").unwrap();
        session.make_dir("newdir").unwrap();
        session.delete_file("renamed.bin").unwrap();
        session.remove_dir("newdir").unwrap();

        drop(session);
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_pasv_reply() {
        let (ip, port) = parse_pasv("227 Entering Passive Mode (127,0,0,1,200,10)").unwrap();
        assert_eq!(ip.to_string(), "127.0.0.1");
        assert_eq!(port, 200 * 256 + 10);
        assert!(parse_pasv("nonsense").is_none());
        assert_eq!(
            parse_epsv("229 Extended Passive Mode (|||12345|)"),
            Some(12345)
        );
        assert_eq!(parse_epsv("229 Extended Passive Mode (|||0|)"), None);
    }

    #[test]
    fn parses_unix_list_output() {
        let text = "\
total 12
drwxr-xr-x    2 user group     4096 Dec 12 10:00 docs
-rw-r--r--    1 user group      123 Dec 12 09:59 read me.txt
lrwxrwxrwx    1 user group        4 Dec 12 09:58 link -> docs
";
        let entries = parse_list(text);
        assert_eq!(entries.len(), 3);
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].name, "docs");
        let file = entries.iter().find(|e| e.name == "read me.txt").unwrap();
        assert!(!file.is_dir);
        assert_eq!(file.size, 123);
        let link = entries.iter().find(|e| e.name == "link").unwrap();
        assert_eq!(link.name, "link");
    }

    #[test]
    fn parses_mlsd_output() {
        let text =
            "type=dir;size=0;modify=20260101000000; docs\r\ntype=file;size=99; report.txt\r\n";
        let entries = parse_mlsd(text);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].name, "docs");
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].size, 99);
    }
}
