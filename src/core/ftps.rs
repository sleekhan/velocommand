use crate::core::ftp::{parse_list, parse_mlsd, FtpEntry};
use std::fs::{self, File};
use std::io::Write;
use std::net::Ipv6Addr;
use std::path::Path;
use std::process::{Command, Output, Stdio};

pub struct FtpsSession {
    origin: String,
    auth: String,
    pub cwd: String,
    cached: Option<Vec<FtpEntry>>,
}

impl FtpsSession {
    pub fn connect(
        host: &str,
        port: u16,
        user: &str,
        password: &str,
        implicit: bool,
    ) -> Result<Self, String> {
        let host = host.trim();
        let unbracketed = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        let host = if let Ok(ip) = unbracketed.parse::<Ipv6Addr>() {
            format!("[{ip}]")
        } else if !host.is_empty()
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        {
            host.to_string()
        } else {
            return Err("Enter an FTPS hostname or IP address.".into());
        };
        if user.contains(':')
            || user.contains(char::is_control)
            || password.contains(char::is_control)
        {
            return Err("Invalid FTPS credentials.".into());
        }
        let scheme = if implicit { "ftps" } else { "ftp" };
        let auth = format!("{user}:{password}")
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let mut session = Self {
            origin: format!("{scheme}://{host}:{port}"),
            auth,
            cwd: String::new(),
            cached: None,
        };
        let root = format!("{}/", session.origin);
        let output = session
            .command()
            .args(["--head", "--write-out", "%{ftp_entry_path}", "--url", &root])
            .arg("--output")
            .arg("/dev/null")
            .run(&session.auth)?;
        session.cwd = String::from_utf8(output.stdout).map_err(|error| error.to_string())?;
        if !session.cwd.starts_with('/') {
            return Err("The FTPS server did not report an absolute login directory.".into());
        }
        session.cached = Some(session.list(&session.cwd)?);
        Ok(session)
    }

    fn command(&self) -> Command {
        let mut command = Command::new("/usr/bin/curl");
        command.args([
            "-q",
            "--silent",
            "--show-error",
            "--globoff",
            "--path-as-is",
            "--proto",
            "=ftp,ftps",
            "--ssl-reqd",
            "--ftp-skip-pasv-ip",
            "--noproxy",
            "*",
            "--connect-timeout",
            "10",
            "--speed-limit",
            "1",
            "--speed-time",
            "30",
            "--config",
            "-",
        ]);
        command.stdout(Stdio::piped());
        command
    }

    fn absolute(&self, path: &str) -> Result<String, String> {
        if path.contains(['\r', '\n', '\0']) {
            return Err("Invalid character in FTPS path.".into());
        }
        if path.starts_with('/') {
            Ok(path.to_string())
        } else {
            Ok(format!("{}/{path}", self.cwd.trim_end_matches('/')))
        }
    }

    fn url(&self, absolute: &str) -> String {
        let mut url = format!("{}//", self.origin);
        for byte in absolute.trim_start_matches('/').bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
                url.push(char::from(byte));
            } else {
                use std::fmt::Write as _;
                let _ = write!(url, "%{byte:02X}");
            }
        }
        url
    }

    fn list(&self, path: &str) -> Result<Vec<FtpEntry>, String> {
        let mut url = self.url(path);
        if path != "/" && !url.ends_with('/') {
            url.push('/');
        }
        let output = self
            .command()
            .args(["--request", "MLSD", "--url", &url])
            .run_raw(&self.auth)?;
        if output.status.success() {
            return Ok(parse_mlsd(&String::from_utf8_lossy(&output.stdout)));
        }
        if output.status.code() == Some(19) {
            let output = self.command().args(["--url", &url]).run(&self.auth)?;
            Ok(parse_list(&String::from_utf8_lossy(&output.stdout)))
        } else {
            Err(curl_error(&output))
        }
    }

    pub fn change_dir(&mut self, path: &str) -> Result<(), String> {
        let absolute = self.absolute(path)?;
        let mut components = Vec::new();
        for part in absolute.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    components.pop();
                }
                part => components.push(part),
            }
        }
        let path = format!("/{}", components.join("/"));
        let entries = self.list(&path)?;
        self.cwd = path;
        self.cached = Some(entries);
        Ok(())
    }

    pub fn list_current(&mut self) -> Result<Vec<FtpEntry>, String> {
        match self.cached.take() {
            Some(entries) => Ok(entries),
            None => self.list(&self.cwd),
        }
    }

    pub fn download_to(&mut self, name: &str, file: &mut File) -> Result<u64, String> {
        let url = self.url(&self.absolute(name)?);
        let sink = file.try_clone().map_err(|error| error.to_string())?;
        self.command()
            .args(["--url", &url])
            .stdout(Stdio::from(sink))
            .run(&self.auth)?;
        file.metadata()
            .map(|meta| meta.len())
            .map_err(|error| error.to_string())
    }

    pub fn upload(&mut self, local: &Path, name: &str) -> Result<u64, String> {
        let size = fs::metadata(local)
            .map_err(|error| error.to_string())?
            .len();
        let absolute = if local.is_absolute() {
            local.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|error| error.to_string())?
                .join(local)
        };
        let url = self.url(&self.absolute(name)?);
        self.command()
            .arg("--upload-file")
            .arg(absolute)
            .args(["--url", &url])
            .run(&self.auth)?;
        Ok(size)
    }

    fn send_commands(&mut self, commands: &[String]) -> Result<(), String> {
        let mut command = self.command();
        for line in commands {
            command.arg("--quote").arg(line);
        }
        let root = format!("{}/", self.origin);
        command
            .args(["--head", "--url", &root, "--output", "/dev/null"])
            .run(&self.auth)?;
        self.cached = None;
        Ok(())
    }

    pub fn make_dir(&mut self, name: &str) -> Result<(), String> {
        self.send_commands(&[format!("MKD {}", self.absolute(name)?)])
    }

    pub fn remove_dir(&mut self, name: &str) -> Result<(), String> {
        self.send_commands(&[format!("RMD {}", self.absolute(name)?)])
    }

    pub fn delete_file(&mut self, name: &str) -> Result<(), String> {
        self.send_commands(&[format!("DELE {}", self.absolute(name)?)])
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.send_commands(&[
            format!("RNFR {}", self.absolute(from)?),
            format!("RNTO {}", self.absolute(to)?),
        ])
    }
}

trait CurlRun {
    fn run_raw(&mut self, auth: &str) -> Result<Output, String>;

    fn run(&mut self, auth: &str) -> Result<Output, String> {
        let output = self.run_raw(auth)?;
        if output.status.success() {
            Ok(output)
        } else {
            Err(curl_error(&output))
        }
    }
}

impl CurlRun for Command {
    fn run_raw(&mut self, auth: &str) -> Result<Output, String> {
        // Credentials enter curl through its configuration stream.
        let mut child = self
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Start FTPS connection: {error}"))?;
        let write = writeln!(child.stdin.take().unwrap(), "user = \"{auth}\"");
        let output = child
            .wait_with_output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            write.map_err(|error| error.to_string())?;
        }
        Ok(output)
    }
}

fn curl_error(output: &Output) -> String {
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    format!("FTPS {}: {}", output.status, diagnostics.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_absolute_paths_and_rejects_invalid_input() {
        let session = FtpsSession {
            origin: "ftp://example.com:21".into(),
            auth: String::new(),
            cwd: "/home".into(),
            cached: None,
        };
        assert_eq!(session.url("/"), "ftp://example.com:21//");
        let path = session.absolute("folder/메모 #%.txt").unwrap();
        assert_eq!(
            session.url(&path),
            "ftp://example.com:21//home/folder/%EB%A9%94%EB%AA%A8%20%23%25.txt"
        );
        assert!(session.absolute("new\rname").is_err());
        assert!(FtpsSession::connect("example.com/@foo", 21, "user", "pass", false).is_err());
    }
}
