use crate::core::fs_entry::{
    display_filename, format_size, is_supported_archive_path, split_stem_ext,
};
use crate::core::ftp::{FtpEntry, FtpSession};
use crate::core::ftps::FtpsSession;
use crate::core::sftp::SftpSession;
use crate::i18n::{message, tr, Lang};
use crate::storage::config::{RemoteProfile, RemoteProtocol as Protocol};
use crate::ui::dialogs::dialog_window;
use crate::ui::icons::{file_icon_kind, paint_icon};
use egui::{Color32, Context, Ui};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

impl Protocol {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ftp => "FTP",
            Self::Ftps => "FTPS (Explicit)",
            Self::FtpsImplicit => "FTPS (Implicit)",
            Self::Sftp => "SFTP",
        }
    }

    pub(crate) fn port(self) -> &'static str {
        match self {
            Self::Ftp | Self::Ftps => "21",
            Self::FtpsImplicit => "990",
            Self::Sftp => "22",
        }
    }
}

enum Session {
    Ftp(FtpSession),
    Ftps(FtpsSession),
    Sftp(SftpSession),
}

macro_rules! both {
    ($session:expr, $binding:ident => $operation:expr) => {
        match $session {
            Session::Ftp($binding) => $operation,
            Session::Ftps($binding) => $operation,
            Session::Sftp($binding) => $operation,
        }
    };
}

struct Connection {
    protocol: Protocol,
    host: String,
    port: u16,
    user: String,
    auth: String,
}

enum Action {
    Connect(Connection),
    Refresh,
    Navigate(String),
    Create(String),
    Delete(FtpEntry),
    Rename(String, String),
    Download(String, PathBuf),
    Upload(Vec<PathBuf>),
}

#[derive(Default)]
struct Reply {
    session: Option<Session>,
    cwd: Option<String>,
    entries: Option<Vec<FtpEntry>>,
    status: String,
    error: Option<String>,
    refresh_local: bool,
}

fn file_name(name: &str) -> Result<&str, String> {
    let mut parts = Path::new(name).components();
    if matches!(parts.next(), Some(Component::Normal(part)) if part == name)
        && parts.next().is_none()
        && !name.contains(['\r', '\n', '\0'])
    {
        Ok(name)
    } else {
        Err(format!("Invalid file name: {name:?}"))
    }
}

fn refresh(session: &mut Session, reply: &mut Reply) {
    reply.cwd = Some(both!(&*session, s => s.cwd.clone()));
    match both!(session, s => s.list_current()) {
        Ok(entries) => reply.entries = Some(entries),
        Err(error) => {
            reply.entries = Some(Vec::new());
            if let Some(existing) = &mut reply.error {
                existing.push_str(&format!("\nRefresh failed: {error}"));
            } else {
                reply.error = Some(error);
            }
        }
    }
}

fn run(session: Option<Session>, action: Action, lang: Lang) -> Reply {
    let mut reply = Reply::default();
    if let Action::Connect(connection) = action {
        let Connection {
            protocol,
            host,
            port,
            user,
            auth,
        } = connection;
        let result = match protocol {
            Protocol::Ftp => FtpSession::connect(&host, port, &user, &auth).map(Session::Ftp),
            Protocol::Ftps | Protocol::FtpsImplicit => FtpsSession::connect(
                &host,
                port,
                &user,
                &auth,
                protocol == Protocol::FtpsImplicit,
            )
            .map(Session::Ftps),
            Protocol::Sftp => SftpSession::connect(&host, port, &user, &auth).map(Session::Sftp),
        };
        match result {
            Ok(mut session) => {
                reply.status = message(lang, "Connected to {0}:{1}", &[&host, &port.to_string()]);
                refresh(&mut session, &mut reply);
                reply.session = Some(session);
            }
            Err(error) => reply.error = Some(error),
        }
        return reply;
    }

    let Some(mut session) = session else {
        reply.error = Some(tr(lang, "Connect to a server first.").into());
        return reply;
    };
    let result = (|| {
        match action {
            Action::Connect(_) => unreachable!(),
            Action::Refresh => refresh(&mut session, &mut reply),
            Action::Navigate(path) => {
                both!(&mut session, s => s.change_dir(&path))?;
                refresh(&mut session, &mut reply);
            }
            Action::Create(name) => {
                both!(&mut session, s => s.make_dir(file_name(&name)?))?;
                refresh(&mut session, &mut reply);
            }
            Action::Delete(entry) => {
                let name = file_name(&entry.name)?;
                if entry.is_dir {
                    both!(&mut session, s => s.remove_dir(name))?;
                } else {
                    both!(&mut session, s => s.delete_file(name))?;
                }
                reply.status = message(lang, "Deleted {0}", &[name]);
                refresh(&mut session, &mut reply);
            }
            Action::Rename(from, to) => {
                both!(&mut session, s => s.rename(file_name(&from)?, file_name(&to)?))?;
                reply.status = message(lang, "Renamed {0} to {1}", &[&from, &to]);
                refresh(&mut session, &mut reply);
            }
            Action::Download(name, dir) => {
                let dest = dir.join(file_name(&name)?);
                if dest.symlink_metadata().is_ok() {
                    return Err(format!("Already exists: {}", dest.display()));
                }
                let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
                let size = match &mut session {
                    Session::Ftp(s) => s.download_to(&name, temp.as_file_mut()),
                    Session::Ftps(s) => s.download_to(&name, temp.as_file_mut()),
                    Session::Sftp(s) => s.download(&name, temp.as_file_mut()),
                }?;
                temp.persist_noclobber(dest).map_err(|e| e.to_string())?;
                reply.refresh_local = true;
                reply.status = message(lang, "Downloaded {0} ({1})", &[&name, &format_size(size)]);
            }
            Action::Upload(paths) => {
                let mut names: std::collections::HashSet<_> =
                    both!(&mut session, s => s.list_current())?
                        .into_iter()
                        .map(|entry| entry.name)
                        .collect();
                let mut errors = Vec::new();
                let mut count = 0;
                for source in paths {
                    let result = (|| {
                        let name = source
                            .file_name()
                            .and_then(|name| name.to_str())
                            .ok_or_else(|| "The local file name is not valid UTF-8.".to_string())?;
                        let name = file_name(name)?;
                        if !names.insert(name.to_string()) {
                            return Err("A remote entry with this name already exists.".into());
                        }
                        both!(&mut session, s => s.upload(&source, name))
                    })();
                    match result {
                        Ok(_) => count += 1,
                        Err(error) => errors.push(format!("{}: {error}", source.display())),
                    }
                }
                if !errors.is_empty() {
                    reply.error = Some(errors.join("\n"));
                }
                reply.status = message(lang, "Uploaded {0} file(s)", &[&count.to_string()]);
                refresh(&mut session, &mut reply);
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        reply.error = Some(error);
    }
    reply.session = Some(session);
    reply
}

pub struct RemoteBrowser {
    protocol: Protocol,
    host: String,
    port: String,
    user: String,
    password: String,
    identity: String,
    saved: Option<usize>,
    session: Option<Session>,
    pending: Option<Receiver<Reply>>,
    entries: Vec<FtpEntry>,
    selected: Option<usize>,
    confirm_delete: bool,
    path: String,
    folder: String,
    rename: String,
    status: String,
    error: Option<String>,
}

impl Default for RemoteBrowser {
    fn default() -> Self {
        Self {
            protocol: Protocol::Ftp,
            host: String::new(),
            port: Protocol::Ftp.port().into(),
            user: "anonymous".into(),
            password: String::new(),
            identity: String::new(),
            saved: None,
            session: None,
            pending: None,
            entries: Vec::new(),
            selected: None,
            confirm_delete: false,
            path: String::new(),
            folder: String::new(),
            rename: String::new(),
            status: String::new(),
            error: None,
        }
    }
}

pub struct RemoteView<'a> {
    pub profiles: &'a mut Vec<RemoteProfile>,
    pub config_dirty: &'a mut bool,
    pub lang: Lang,
    pub icons: bool,
    pub accent: Color32,
}

impl RemoteBrowser {
    fn poll(&mut self, lang: Lang) -> bool {
        let Some(receiver) = &self.pending else {
            return false;
        };
        match receiver.try_recv() {
            Ok(reply) => {
                self.pending = None;
                self.session = reply.session;
                if let Some(cwd) = reply.cwd {
                    self.path = cwd;
                }
                if let Some(entries) = reply.entries {
                    self.entries = entries;
                    self.selected = None;
                    self.confirm_delete = false;
                }
                self.status = reply.status;
                self.error = reply.error;
                reply.refresh_local
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.error = Some(tr(lang, "The remote operation stopped unexpectedly.").into());
                false
            }
        }
    }

    fn start(&mut self, ctx: &Context, action: Action, lang: Lang) {
        let session = self.session.take();
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        self.status.clear();
        self.error = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(run(session, action, lang));
            ctx.request_repaint();
        });
    }

    fn login(
        &mut self,
        ui: &mut Ui,
        profiles: &mut Vec<RemoteProfile>,
        config_dirty: &mut bool,
        lang: Lang,
    ) -> Option<Action> {
        let label = |key| tr(lang, key);
        if !profiles.is_empty() {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("remote_profiles")
                    .selected_text(label("Saved connections"))
                    .show_ui(ui, |ui| {
                        for (index, profile) in profiles.iter().enumerate() {
                            let title = format!(
                                "{} · {}@{}:{}",
                                tr(lang, profile.protocol.name()),
                                profile.user,
                                profile.host,
                                profile.port
                            );
                            if ui
                                .selectable_label(self.saved == Some(index), title)
                                .clicked()
                            {
                                self.saved = Some(index);
                                self.protocol = profile.protocol;
                                self.host.clone_from(&profile.host);
                                self.port = profile.port.to_string();
                                self.user.clone_from(&profile.user);
                                self.identity.clone_from(&profile.identity);
                                self.password.clear();
                            }
                        }
                    });
                if let Some(index) = self.saved.filter(|index| *index < profiles.len()) {
                    if ui.small_button(label("Remove saved connection")).clicked() {
                        profiles.remove(index);
                        self.saved = None;
                        *config_dirty = true;
                    }
                }
            });
        }

        let previous = self.protocol;
        ui.horizontal(|ui| {
            for protocol in [
                Protocol::Ftp,
                Protocol::Ftps,
                Protocol::FtpsImplicit,
                Protocol::Sftp,
            ] {
                ui.selectable_value(&mut self.protocol, protocol, tr(lang, protocol.name()));
            }
        });
        if previous != self.protocol {
            self.port = self.protocol.port().into();
            if self.user.is_empty() || self.user == "anonymous" {
                self.user = if self.protocol != Protocol::Sftp {
                    "anonymous".into()
                } else {
                    String::new()
                };
            }
        }
        egui::Grid::new("remote_login")
            .num_columns(2)
            .show(ui, |ui| {
                for (label, value) in [
                    ("Host", &mut self.host),
                    ("Port", &mut self.port),
                    ("User", &mut self.user),
                ] {
                    ui.label(tr(lang, label));
                    ui.text_edit_singleline(value);
                    ui.end_row();
                }
                if self.protocol != Protocol::Sftp {
                    ui.label(label("Password"));
                    ui.add(egui::TextEdit::singleline(&mut self.password).password(true));
                } else {
                    ui.label(label("SSH key file"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.identity)
                            .hint_text(label("Optional · default keys or ssh-agent")),
                    );
                }
                ui.end_row();
            });
        if self.protocol == Protocol::Sftp {
            ui.label(label("SFTP verifies the server key using SSH known_hosts."));
        }
        let (connect, save) = ui
            .horizontal(|ui| {
                let enabled = !self.host.trim().is_empty();
                let connect = ui
                    .add_enabled(enabled, egui::Button::new(label("Connect")))
                    .clicked();
                let save = ui
                    .add_enabled(enabled, egui::Button::new(label("Save connection")))
                    .clicked();
                (connect, save)
            })
            .inner;
        if !connect && !save {
            return None;
        }
        let Ok(port @ 1..) = self.port.trim().parse::<u16>() else {
            self.error = Some(label("Enter a port from 1 to 65535.").into());
            return None;
        };
        if save {
            let profile = RemoteProfile {
                protocol: self.protocol,
                host: self.host.trim().into(),
                port,
                user: self.user.trim().into(),
                identity: if self.protocol == Protocol::Sftp {
                    self.identity.trim().into()
                } else {
                    String::new()
                },
            };
            let existing = profiles.iter().position(|saved| {
                saved.protocol == profile.protocol
                    && saved.host == profile.host
                    && saved.port == profile.port
                    && saved.user == profile.user
            });
            if let Some(index) = existing {
                profiles[index] = profile;
                self.saved = Some(index);
            } else {
                self.saved = Some(profiles.len());
                profiles.push(profile);
            }
            self.error = None;
            self.status = label("Connection saved").into();
            *config_dirty = true;
            return None;
        }
        let auth = if self.protocol != Protocol::Sftp {
            std::mem::take(&mut self.password)
        } else {
            self.identity.clone()
        };
        Some(Action::Connect(Connection {
            protocol: self.protocol,
            host: self.host.trim().into(),
            port,
            user: self.user.clone(),
            auth,
        }))
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        title: &str,
        local_dir: &Path,
        upload_sources: impl FnOnce() -> Vec<PathBuf>,
        options: RemoteView<'_>,
    ) -> (bool, bool) {
        let RemoteView {
            profiles,
            config_dirty,
            lang,
            icons,
            accent,
        } = options;
        let label = |key| tr(lang, key);
        let refresh_local = self.poll(lang);
        let mut open = true;
        let mut action = None;
        let mut disconnect = false;
        dialog_window(ctx, title)
            .open(&mut open)
            .default_size([760.0, 510.0])
            .show(ctx, |ui| {
                if self.pending.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(label("Working…"));
                    });
                } else if self.session.is_none() {
                    action = self.login(ui, profiles, config_dirty, lang);
                } else {
                    ui.horizontal(|ui| {
                        if ui.button(label("Disconnect")).clicked() {
                            disconnect = true;
                        }
                        if ui.button(label("Refresh")).clicked() {
                            action = Some(Action::Refresh);
                        }
                        if ui.button(label("Up")).clicked() {
                            action = Some(Action::Navigate("..".into()));
                        }
                        let response = ui.text_edit_singleline(&mut self.path);
                        if ui.button(label("Go")).clicked()
                            || (response.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            action = Some(Action::Navigate(self.path.clone()));
                        }
                    });
                    ui.separator();
                    let row_height = ui.spacing().interact_size.y;
                    egui::ScrollArea::vertical()
                        .max_height((ui.available_height() - 128.0).max(150.0))
                        .auto_shrink([false, false])
                        .show_rows(ui, row_height, self.entries.len(), |ui, rows| {
                            for index in rows {
                                let entry = &self.entries[index];
                                ui.horizontal(|ui| {
                                    if icons {
                                        let (_, ext) = split_stem_ext(&entry.name);
                                        let kind = file_icon_kind(
                                            false,
                                            entry.is_dir,
                                            false,
                                            is_supported_archive_path(Path::new(&entry.name)),
                                            &ext,
                                        );
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(16.0, 16.0),
                                            egui::Sense::hover(),
                                        );
                                        paint_icon(
                                            ui.painter(),
                                            rect,
                                            kind,
                                            ui.visuals().text_color(),
                                            accent,
                                        );
                                    }
                                    let response = ui.selectable_label(
                                        self.selected == Some(index),
                                        display_filename(&entry.name).into_owned(),
                                    );
                                    if response.clicked() {
                                        self.selected = Some(index);
                                        self.rename.clone_from(&entry.name);
                                        self.confirm_delete = false;
                                    }
                                    if response.double_clicked() {
                                        action = Some(if entry.is_dir {
                                            Action::Navigate(entry.name.clone())
                                        } else {
                                            Action::Download(
                                                entry.name.clone(),
                                                local_dir.to_path_buf(),
                                            )
                                        });
                                    }
                                    if !entry.is_dir {
                                        ui.weak(format_size(entry.size));
                                    }
                                });
                            }
                        });
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.folder)
                                .hint_text(label("Folder name")),
                        );
                        if ui
                            .add_enabled(
                                !self.folder.is_empty(),
                                egui::Button::new(label("Create folder")),
                            )
                            .clicked()
                        {
                            action = Some(Action::Create(self.folder.clone()));
                        }
                        if ui.button(label("Upload local selection")).clicked() {
                            let files: Vec<_> = upload_sources()
                                .into_iter()
                                .filter(|p| p.is_file())
                                .collect();
                            if files.is_empty() {
                                self.error = Some(label("Select local files to upload.").into());
                            } else {
                                action = Some(Action::Upload(files));
                            }
                        }
                    });
                    if let Some(entry) = self.selected.and_then(|index| self.entries.get(index)) {
                        ui.horizontal(|ui| {
                            if !entry.is_dir && ui.button(label("Download")).clicked() {
                                action = Some(Action::Download(
                                    entry.name.clone(),
                                    local_dir.to_path_buf(),
                                ));
                            }
                            ui.text_edit_singleline(&mut self.rename);
                            if ui
                                .add_enabled(
                                    !self.rename.is_empty() && self.rename != entry.name,
                                    egui::Button::new(label("Rename")),
                                )
                                .clicked()
                            {
                                action =
                                    Some(Action::Rename(entry.name.clone(), self.rename.clone()));
                            }
                            if ui.button(label("Delete…")).clicked() {
                                self.confirm_delete = true;
                            }
                        });
                        if self.confirm_delete {
                            ui.horizontal(|ui| {
                                ui.label(message(lang, "Permanently delete {0}?", &[&entry.name]));
                                if ui.button(label("Delete")).clicked() {
                                    action = Some(Action::Delete(entry.clone()));
                                    self.confirm_delete = false;
                                }
                                if ui.button(label("Cancel")).clicked() {
                                    self.confirm_delete = false;
                                }
                            });
                        }
                    }
                }
                if let Some(error) = &self.error {
                    ui.colored_label(Color32::from_rgb(248, 113, 113), error);
                }
                if !self.status.is_empty() {
                    ui.weak(&self.status);
                }
            });
        if disconnect {
            self.session = None;
            self.entries.clear();
            self.selected = None;
            self.confirm_delete = false;
            self.error = None;
            self.status.clear();
        } else if let Some(action) = action {
            self.start(ctx, action, lang);
        }
        (open, refresh_local)
    }
}
