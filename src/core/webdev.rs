//! Web-development helpers for the active pane folder.
//!
//! - Project detection: walks up from a folder to find the nearest
//!   `package.json` (classifying Vite / Next.js / Vue / Angular / plain
//!   Node from its dependencies) or `index.html`, picks the package manager
//!   from lockfiles, and reads the `scripts` table.
//! - Static preview: a tiny HTTP server bound to `127.0.0.1` that serves one
//!   folder (with path-traversal defense and directory listings), so HTML
//!   work can be previewed without any external tooling.
//! - Dev-command sessions: run `npm run dev`-style commands in their own
//!   process group, stream their output lines, detect the printed
//!   `http://localhost:<port>` URL, and stop the whole group on request.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::process::CommandExt;

// ---------------------------------------------------------------------------
// Project detection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
    None,
}

impl PackageManager {
    pub fn binary(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
            Self::None => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
            Self::None => "—",
        }
    }

    /// Arguments that run a package.json script with this manager.
    pub fn run_script_args(self, script: &str) -> Vec<String> {
        match self {
            Self::Npm | Self::Bun => vec!["run".to_string(), script.to_string()],
            Self::Pnpm | Self::Yarn => vec![script.to_string()],
            Self::None => Vec::new(),
        }
    }

    pub fn install_args(self) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            _ => vec!["install".to_string()],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectKind {
    Static,
    Node,
    Vite,
    NextJs,
    Vue,
    Angular,
}

impl ProjectKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Static => "Static HTML",
            Self::Node => "Node.js",
            Self::Vite => "Vite",
            Self::NextJs => "Next.js",
            Self::Vue => "Vue",
            Self::Angular => "Angular",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectScript {
    pub name: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub root: PathBuf,
    pub kind: ProjectKind,
    pub scripts: Vec<ProjectScript>,
    pub package_manager: PackageManager,
    pub has_index_html: bool,
}

impl ProjectInfo {
    pub fn is_node(&self) -> bool {
        self.kind != ProjectKind::Static
    }

    fn static_project(root: PathBuf, has_index_html: bool) -> Self {
        Self {
            root,
            kind: ProjectKind::Static,
            scripts: Vec::new(),
            package_manager: PackageManager::None,
            has_index_html,
        }
    }
}

/// Detect the web project governing `dir`: the nearest ancestor containing
/// a `package.json`, else the nearest ancestor containing `index.html`,
/// else `dir` itself as a static folder.
pub fn detect_project(dir: &Path) -> ProjectInfo {
    let mut static_root: Option<PathBuf> = None;
    for ancestor in dir.ancestors() {
        let manifest = ancestor.join("package.json");
        if manifest.is_file() {
            return read_node_project(ancestor.to_path_buf(), &manifest);
        }
        if static_root.is_none() && ancestor.join("index.html").is_file() {
            static_root = Some(ancestor.to_path_buf());
        }
    }
    match static_root {
        Some(root) => ProjectInfo::static_project(root, true),
        None => ProjectInfo::static_project(dir.to_path_buf(), false),
    }
}

fn has_config_file(root: &Path, stems: &[&str]) -> bool {
    const EXTS: [&str; 5] = ["ts", "js", "mts", "mjs", "cjs"];
    stems.iter().any(|stem| {
        EXTS.iter()
            .any(|ext| root.join(format!("{stem}.{ext}")).is_file())
    })
}

fn detect_package_manager(root: &Path) -> PackageManager {
    const LOCKFILES: [(&str, PackageManager); 5] = [
        ("pnpm-lock.yaml", PackageManager::Pnpm),
        ("yarn.lock", PackageManager::Yarn),
        ("bun.lockb", PackageManager::Bun),
        ("bun.lock", PackageManager::Bun),
        ("package-lock.json", PackageManager::Npm),
    ];
    for (name, manager) in LOCKFILES {
        if root.join(name).is_file() {
            return manager;
        }
    }
    PackageManager::Npm
}

fn read_node_project(root: PathBuf, manifest: &Path) -> ProjectInfo {
    let text = std::fs::read_to_string(manifest).unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();

    let mut scripts = Vec::new();
    if let Some(obj) = value.get("scripts").and_then(serde_json::Value::as_object) {
        // serde_json's default Map is BTreeMap-backed, so keys are sorted.
        for (name, command) in obj {
            if let Some(command) = command.as_str() {
                scripts.push(ProjectScript {
                    name: name.clone(),
                    command: command.to_string(),
                });
            }
        }
    }

    let mut deps = HashSet::new();
    for field in ["dependencies", "devDependencies"] {
        if let Some(obj) = value.get(field).and_then(serde_json::Value::as_object) {
            deps.extend(obj.keys().cloned());
        }
    }

    let kind = if deps.contains("next") || has_config_file(&root, &["next.config"]) {
        ProjectKind::NextJs
    } else if deps.contains("vite") || has_config_file(&root, &["vite.config"]) {
        ProjectKind::Vite
    } else if deps.contains("@angular/core") {
        ProjectKind::Angular
    } else if deps.contains("vue") || deps.contains("@vue/cli-service") {
        ProjectKind::Vue
    } else {
        ProjectKind::Node
    };

    ProjectInfo {
        root: root.clone(),
        kind,
        scripts,
        package_manager: detect_package_manager(&root),
        has_index_html: root.join("index.html").is_file(),
    }
}

/// The current Git branch for `dir` (or an ancestor), read straight from
/// `.git/HEAD` — no subprocess. Detached HEADs return a short commit id.
pub fn git_branch(dir: &Path) -> Option<String> {
    for ancestor in dir.ancestors() {
        let dot_git = ancestor.join(".git");
        let git_dir = if dot_git.is_dir() {
            dot_git
        } else if dot_git.is_file() {
            // Linked worktree: ".git" is a file pointing at the real dir.
            let text = std::fs::read_to_string(&dot_git).ok()?;
            let target = text.strip_prefix("gitdir:")?.trim();
            let path = PathBuf::from(target);
            if path.is_absolute() {
                path
            } else {
                ancestor.join(path)
            }
        } else {
            continue;
        };
        let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
        let head = head.trim();
        if let Some(branch) = head.strip_prefix("ref: refs/heads/") {
            if !branch.is_empty() {
                return Some(branch.to_string());
            }
        }
        if !head.is_empty() {
            return Some(head.chars().take(12).collect());
        }
        return None;
    }
    None
}

// ---------------------------------------------------------------------------
// Static preview server (127.0.0.1 only)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

fn text_response(status: u16, message: &str) -> HttpResponse {
    HttpResponse {
        status,
        content_type: "text/plain; charset=utf-8".to_string(),
        body: message.as_bytes().to_vec(),
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_value(bytes[i + 1])?;
            let lo = hex_value(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn mime_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "xml" => "application/xml",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn url_encode_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn serve_file(path: &Path) -> HttpResponse {
    match std::fs::read(path) {
        Ok(body) => HttpResponse {
            status: 200,
            content_type: mime_type(path).to_string(),
            body,
        },
        Err(_) => text_response(404, "Not Found"),
    }
}

fn directory_listing(dir: &Path) -> HttpResponse {
    let mut entries: Vec<_> = match std::fs::read_dir(dir) {
        Ok(rd) => rd.flatten().collect(),
        Err(_) => return text_response(404, "Not Found"),
    };
    entries.sort_by_key(|e| {
        (
            !e.path().is_dir(),
            e.file_name().to_string_lossy().into_owned(),
        )
    });
    let title = dir.display().to_string();
    let mut body = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{}</title></head><body><h3>{}</h3><ul>",
        html_escape(&title),
        html_escape(&title)
    );
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let suffix = if entry.path().is_dir() { "/" } else { "" };
        body.push_str(&format!(
            "<li><a href=\"{}\">{}{}</a></li>",
            url_encode_component(&name),
            html_escape(&name),
            suffix
        ));
    }
    body.push_str("</ul></body></html>");
    HttpResponse {
        status: 200,
        content_type: "text/html; charset=utf-8".to_string(),
        body: body.into_bytes(),
    }
}

/// Pure request handler: map a method + raw target to a response for files
/// under `root`. Path traversal (`..`, `%2e%2e`, absolute paths, backslash
/// separators) is rejected and symlinks escaping the root are refused.
pub fn handle_request(root: &Path, method: &str, raw_target: &str) -> HttpResponse {
    if method != "GET" && method != "HEAD" {
        return text_response(405, "Method Not Allowed");
    }
    let target = raw_target.split(['?', '#']).next().unwrap_or("");
    let decoded = match percent_decode(target) {
        Some(d) => d,
        None => return text_response(400, "Bad Request"),
    };
    if decoded.contains('\0') {
        return text_response(400, "Bad Request");
    }
    let mut relative = PathBuf::new();
    for part in decoded.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains('\\') || part.contains(':') {
            return text_response(403, "Forbidden");
        }
        relative.push(part);
    }
    let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let resolved = match std::fs::canonicalize(root.join(&relative)) {
        Ok(path) => path,
        Err(_) => return text_response(404, "Not Found"),
    };
    if !resolved.starts_with(&root_canonical) {
        return text_response(403, "Forbidden");
    }
    if resolved.is_dir() {
        let index = resolved.join("index.html");
        if index.is_file() {
            serve_file(&index)
        } else {
            directory_listing(&resolved)
        }
    } else if resolved.is_file() {
        serve_file(&resolved)
    } else {
        text_response(404, "Not Found")
    }
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    }
}

fn handle_connection(root: &Path, stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if request.len() >= 8192 {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&request);
    let first_line = text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    if method.is_empty() {
        return;
    }
    let response = handle_request(root, method, target);
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.status,
        status_text(response.status),
        response.content_type,
        response.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    if method != "HEAD" {
        let _ = stream.write_all(&response.body);
    }
    let _ = stream.flush();
}

/// A running static preview server. Dropping (or [`stop`](Self::stop)) shuts
/// it down and joins its thread.
pub struct StaticServer {
    addr: SocketAddr,
    root: PathBuf,
    shutdown: std::sync::Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StaticServer {
    /// Bind `127.0.0.1:port` (0 = pick a free port) and serve `root` in a
    /// background thread.
    pub fn start(root: &Path, port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let addr = listener.local_addr()?;
        let shutdown = std::sync::Arc::new(AtomicBool::new(false));
        let flag = shutdown.clone();
        let root_buf = root.to_path_buf();
        let thread = std::thread::spawn(move || loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    handle_connection(&root_buf, &mut stream);
                }
                Err(_) => {
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                }
            }
        });
        Ok(Self {
            addr,
            root: root.to_path_buf(),
            shutdown,
            thread: Some(thread),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.addr.port())
    }

    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // Wake the blocking accept() so the thread can notice and exit.
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for StaticServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Pick a currently-free loopback port (bind-and-release; best effort).
pub fn find_free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
        .unwrap_or(8000)
}

// ---------------------------------------------------------------------------
// Dev command sessions
// ---------------------------------------------------------------------------

/// Extract the first `http://localhost:<port>…` / `http://127.0.0.1:<port>…`
/// URL from a dev-server output line.
pub fn extract_local_url(line: &str) -> Option<String> {
    for needle in ["http://localhost:", "http://127.0.0.1:"] {
        if let Some(idx) = line.find(needle) {
            let rest = &line[idx..];
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | ')' | ']'))
                .unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ';']);
            if url.len() > needle.len() {
                return Some(url.to_string());
            }
        }
    }
    None
}

fn spawn_pipe<R: Read + Send + 'static>(reader: Option<R>, tx: mpsc::Sender<String>) {
    if let Some(reader) = reader {
        std::thread::spawn(move || {
            let mut buffered = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match buffered.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = line.trim_end_matches(['\n', '\r']).to_string();
                        if tx.send(text).is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
}

/// A running dev command (e.g. `npm run dev`) with streamed output lines.
/// On Unix the child leads its own process group so [`stop`](Self::stop)
/// terminates the whole tree (shell → npm → dev server), not just the shell.
pub struct CommandSession {
    label: String,
    child: Child,
    lines: Receiver<String>,
    finished: Option<i32>,
    /// First localhost URL seen in the output, if any.
    pub detected_url: Option<String>,
}

impl CommandSession {
    pub fn spawn(
        label: String,
        program: &str,
        args: &[String],
        cwd: &Path,
    ) -> std::io::Result<Self> {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        unsafe {
            command.pre_exec(|| {
                if libc::setpgid(0, 0) == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            });
        }
        let mut child = command.spawn()?;
        let (tx, rx) = mpsc::channel();
        spawn_pipe(child.stdout.take(), tx.clone());
        spawn_pipe(child.stderr.take(), tx);
        Ok(Self {
            label,
            child,
            lines: rx,
            finished: None,
            detected_url: None,
        })
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// Exit code once the child has finished (polls `try_wait`).
    pub fn is_finished(&mut self) -> Option<i32> {
        if let Some(code) = self.finished {
            return Some(code);
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                self.finished = Some(code);
                Some(code)
            }
            Ok(None) => None,
            Err(_) => {
                self.finished = Some(-1);
                Some(-1)
            }
        }
    }

    pub fn finished_code(&self) -> Option<i32> {
        self.finished
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Move all buffered output lines into `sink` (keeping at most `cap`
    /// lines), recording the first localhost URL seen.
    pub fn drain_lines(&mut self, sink: &mut Vec<String>, cap: usize) {
        while let Ok(line) = self.lines.try_recv() {
            if self.detected_url.is_none() {
                self.detected_url = extract_local_url(&line);
            }
            sink.push(line);
        }
        if cap > 0 {
            while sink.len() > cap {
                sink.remove(0);
            }
        }
    }

    /// Terminate the child (its whole process group on Unix), escalating to
    /// SIGKILL after a short grace period.
    pub fn stop(&mut self) {
        if self.finished.is_some() {
            return;
        }
        let pid = self.child.id() as i32;
        #[cfg(unix)]
        unsafe {
            libc::killpg(pid, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    self.finished = Some(status.code().unwrap_or(-1));
                    return;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => break,
            }
        }
        #[cfg(unix)]
        unsafe {
            libc::killpg(pid, libc::SIGKILL);
        }
        let _ = self.child.kill();
        if let Ok(status) = self.child.wait() {
            self.finished = Some(status.code().unwrap_or(-1));
        } else {
            self.finished = Some(-1);
        }
    }
}

impl Drop for CommandSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Run a package.json script: `npm run <script>`, `pnpm <script>`, …
pub fn spawn_script(
    root: &Path,
    manager: PackageManager,
    script: &str,
) -> std::io::Result<CommandSession> {
    let args = manager.run_script_args(script);
    let label = format!("{} run {}", manager.label(), script);
    CommandSession::spawn(label, manager.binary(), &args, root)
}

/// Run `<manager> install` in the project root.
pub fn spawn_install(root: &Path, manager: PackageManager) -> std::io::Result<CommandSession> {
    let label = format!("{} install", manager.label());
    CommandSession::spawn(label, manager.binary(), &manager.install_args(), root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn detects_vite_project_with_yarn_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"dev":"vite","build":"vite build"},"devDependencies":{"vite":"^5"}}"#,
        )
        .unwrap();
        fs::write(root.join("yarn.lock"), "").unwrap();
        fs::write(root.join("vite.config.ts"), "").unwrap();
        // Detection from a subdirectory walks up to the project root.
        let src = root.join("src");
        fs::create_dir(&src).unwrap();

        let info = detect_project(&src);
        assert_eq!(info.root, root);
        assert_eq!(info.kind, ProjectKind::Vite);
        assert_eq!(info.package_manager, PackageManager::Yarn);
        assert_eq!(info.scripts.len(), 2);
        assert_eq!(info.scripts[0].name, "build");
        assert_eq!(
            info.package_manager.run_script_args("dev"),
            vec!["dev".to_string()]
        );
    }

    #[test]
    fn detects_next_pnpm_and_static_fallbacks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("package.json"),
            r#"{"dependencies":{"next":"14"},"scripts":{"dev":"next dev"}}"#,
        )
        .unwrap();
        fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
        let info = detect_project(root);
        assert_eq!(info.kind, ProjectKind::NextJs);
        assert_eq!(info.package_manager, PackageManager::Pnpm);
        assert_eq!(
            info.package_manager.run_script_args("dev"),
            vec!["dev".to_string()]
        );

        let static_dir = tempfile::tempdir().unwrap();
        fs::write(static_dir.path().join("index.html"), "<h1>hi</h1>").unwrap();
        let nested = static_dir.path().join("pages");
        fs::create_dir(&nested).unwrap();
        let info = detect_project(&nested);
        assert_eq!(info.kind, ProjectKind::Static);
        assert_eq!(info.root, static_dir.path());
        assert!(info.has_index_html);
        assert_eq!(info.package_manager, PackageManager::None);

        let bare = tempfile::tempdir().unwrap();
        let info = detect_project(bare.path());
        assert_eq!(info.kind, ProjectKind::Static);
        assert!(!info.has_index_html);
        assert_eq!(
            PackageManager::Npm.run_script_args("dev"),
            vec!["run".to_string(), "dev".to_string()]
        );
    }

    #[test]
    fn git_branch_reads_head_ref_and_detached_sha() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        fs::create_dir(&git).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        assert_eq!(git_branch(dir.path()).as_deref(), Some("feature/x"));

        fs::write(git.join("HEAD"), "0123456789abcdef0123\n").unwrap();
        assert_eq!(git_branch(dir.path()).as_deref(), Some("0123456789ab"));

        let plain = tempfile::tempdir().unwrap();
        assert_eq!(git_branch(plain.path()), None);
    }

    #[test]
    fn static_handler_serves_index_files_and_listings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("index.html"), "<h1>home</h1>").unwrap();
        fs::write(root.join("app.js"), "console.log(1)").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("page.html"), "subpage").unwrap();
        fs::create_dir(root.join("listing")).unwrap();
        fs::write(root.join("listing").join("a b.txt"), "x").unwrap();

        let res = handle_request(root, "GET", "/");
        assert_eq!(res.status, 200);
        assert_eq!(res.body, b"<h1>home</h1>");

        let res = handle_request(root, "GET", "/sub/page.html?x=1");
        assert_eq!(res.status, 200);
        assert_eq!(res.body, b"subpage");

        let res = handle_request(root, "GET", "/app.js");
        assert_eq!(res.content_type, "text/javascript; charset=utf-8");

        let res = handle_request(root, "GET", "/listing/");
        assert_eq!(res.status, 200);
        let listing = String::from_utf8(res.body).unwrap();
        assert!(listing.contains("a%20b.txt"), "{listing}");

        assert_eq!(handle_request(root, "HEAD", "/app.js").status, 200);
        assert_eq!(handle_request(root, "POST", "/app.js").status, 405);
        assert_eq!(handle_request(root, "GET", "/missing").status, 404);
    }

    #[test]
    fn static_handler_blocks_traversal_and_encoding_attacks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("site");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("secret.txt"), "nope").unwrap();
        fs::write(root.join("index.html"), "ok").unwrap();

        for target in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/..%2fsecret.txt",
            "/sub/../../secret.txt",
            "/..\\secret.txt",
        ] {
            let res = handle_request(&root, "GET", target);
            assert_ne!(res.status, 200, "{target} must not be served");
            assert!(!String::from_utf8_lossy(&res.body).contains("nope"));
        }
    }

    #[test]
    fn static_server_serves_over_http_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.html"), "hello-http").unwrap();
        let mut server = StaticServer::start(dir.path(), 0).unwrap();
        assert!(server.addr().port() != 0);

        let mut stream = TcpStream::connect(server.addr()).unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        assert!(raw.contains("200 OK"), "{raw}");
        assert!(raw.contains("hello-http"), "{raw}");

        server.stop();
        // The port should refuse new connections once stopped. Retry a few
        // times: under parallel test load a loopback self-connect (another
        // socket's ephemeral source port coinciding with this port) can
        // briefly succeed against an unrelated transient socket.
        let mut refused = false;
        for _ in 0..20 {
            if TcpStream::connect(server.addr()).is_err() {
                refused = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(refused, "server port still accepts connections after stop()");
    }

    #[test]
    fn extracts_localhost_urls_from_dev_output() {
        assert_eq!(
            extract_local_url("  ➜  Local:   http://localhost:5173/").as_deref(),
            Some("http://localhost:5173/")
        );
        assert_eq!(
            extract_local_url("ready on http://127.0.0.1:3000/app.").as_deref(),
            Some("http://127.0.0.1:3000/app")
        );
        assert_eq!(extract_local_url("no url here"), None);
        assert_eq!(extract_local_url("http://localhost:"), None);
    }

    #[cfg(unix)]
    #[test]
    fn command_session_streams_output_and_stops_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = CommandSession::spawn(
            "echo".to_string(),
            "/bin/sh",
            &[
                "-c".to_string(),
                "echo http://localhost:4321/; sleep 5".to_string(),
            ],
            dir.path(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let mut lines = Vec::new();
        session.drain_lines(&mut lines, 100);
        assert_eq!(
            session.detected_url.as_deref(),
            Some("http://localhost:4321/")
        );
        assert!(session.is_finished().is_none());
        session.stop();
        assert!(session.is_finished().is_some());
    }
}
