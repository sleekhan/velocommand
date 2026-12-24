use crate::core::ftp::{FtpEntry, FtpSession};
use crate::core::ftps::FtpsSession;
use crate::core::sftp::SftpSession;
use crate::i18n::{tr, Lang};
use crate::storage::config::{RemoteProfile, RemoteProtocol as Protocol};
use crate::ui::dialogs::{dialog_buttons, dialog_window};
use egui::{Context, Ui};
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

static NEXT_REMOTE_ID: AtomicU64 = AtomicU64::new(1);

impl Protocol {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ftp => "FTP",
            Self::Ftps => "FTPS (Explicit)",
            Self::FtpsImplicit => "FTPS (Implicit)",
            Self::Sftp => "SFTP",
        }
    }

    pub(crate) fn short_tag(self) -> &'static str {
        match self {
            Self::Ftp => "FTP",
            Self::Ftps | Self::FtpsImplicit => "FTPS",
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

pub enum RemoteSession {
    Ftp(FtpSession),
    Ftps(FtpsSession),
    Sftp(SftpSession),
}

impl RemoteSession {
    pub fn cwd(&self) -> String {
        match self {
            Self::Ftp(s) => s.cwd.clone(),
            Self::Ftps(s) => s.cwd.clone(),
            Self::Sftp(s) => s.cwd.clone(),
        }
    }

    pub fn list_current(&mut self) -> Result<Vec<FtpEntry>, String> {
        match self {
            Self::Ftp(s) => s.list_current(),
            Self::Ftps(s) => s.list_current(),
            Self::Sftp(s) => s.list_current(),
        }
    }

    pub fn change_dir(&mut self, path: &str) -> Result<(), String> {
        match self {
            Self::Ftp(s) => s.change_dir(path),
            Self::Ftps(s) => s.change_dir(path),
            Self::Sftp(s) => s.change_dir(path),
        }
    }

    pub fn make_dir(&mut self, name: &str) -> Result<(), String> {
        match self {
            Self::Ftp(s) => s.make_dir(name),
            Self::Ftps(s) => s.make_dir(name),
            Self::Sftp(s) => s.make_dir(name),
        }
    }

    pub fn remove_dir(&mut self, name: &str) -> Result<(), String> {
        match self {
            Self::Ftp(s) => s.remove_dir(name),
            Self::Ftps(s) => s.remove_dir(name),
            Self::Sftp(s) => s.remove_dir(name),
        }
    }

    pub fn delete_file(&mut self, name: &str) -> Result<(), String> {
        match self {
            Self::Ftp(s) => s.delete_file(name),
            Self::Ftps(s) => s.delete_file(name),
            Self::Sftp(s) => s.delete_file(name),
        }
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        match self {
            Self::Ftp(s) => s.rename(from, to),
            Self::Ftps(s) => s.rename(from, to),
            Self::Sftp(s) => s.rename(from, to),
        }
    }

    pub fn download_to(&mut self, name: &str, out: &mut File) -> Result<u64, String> {
        match self {
            Self::Ftp(s) => s.download_to(name, out),
            Self::Ftps(s) => s.download_to(name, out),
            Self::Sftp(s) => s.download(name, out),
        }
    }

    pub fn upload(&mut self, local_path: &Path, remote_name: &str) -> Result<u64, String> {
        match self {
            Self::Ftp(s) => s.upload(local_path, remote_name),
            Self::Ftps(s) => s.upload(local_path, remote_name),
            Self::Sftp(s) => s.upload(local_path, remote_name),
        }
    }
}

#[derive(Clone)]
pub struct ActiveRemote {
    pub id: u64,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub label: String,
    pub session: Arc<Mutex<RemoteSession>>,
}

pub struct ConnectedRemote {
    pub remote: ActiveRemote,
    pub cwd: String,
    pub entries: Vec<FtpEntry>,
}

struct ConnectRequest {
    protocol: Protocol,
    host: String,
    port: u16,
    user: String,
    password: String,
    identity: String,
}

fn connect_remote(req: ConnectRequest) -> Result<ConnectedRemote, String> {
    let mut session = match req.protocol {
        Protocol::Ftp => {
            FtpSession::connect(&req.host, req.port, &req.user, &req.password)
                .map(RemoteSession::Ftp)?
        }
        Protocol::Ftps | Protocol::FtpsImplicit => FtpsSession::connect(
            &req.host,
            req.port,
            &req.user,
            &req.password,
            req.protocol == Protocol::FtpsImplicit,
        )
        .map(RemoteSession::Ftps)?,
        Protocol::Sftp => {
            SftpSession::connect(&req.host, req.port, &req.user, &req.password, &req.identity)
                .map(RemoteSession::Sftp)?
        }
    };
    let cwd = session.cwd();
    let entries = session.list_current()?;
    let id = NEXT_REMOTE_ID.fetch_add(1, Ordering::Relaxed);
    let label = format!("{}: {}", req.protocol.short_tag(), req.host);
    Ok(ConnectedRemote {
        remote: ActiveRemote {
            id,
            protocol: req.protocol,
            host: req.host,
            port: req.port,
            user: req.user,
            label,
            session: Arc::new(Mutex::new(session)),
        },
        cwd,
        entries,
    })
}

pub struct RemoteBrowser {
    protocol: Protocol,
    host: String,
    port: String,
    user: String,
    password: String,
    identity: String,
    saved: Option<usize>,
    pending: Option<Receiver<Result<ConnectedRemote, String>>>,
    status: String,
    error: Option<String>,
}

impl Default for RemoteBrowser {
    fn default() -> Self {
        Self {
            protocol: Protocol::Sftp,
            host: String::new(),
            port: Protocol::Sftp.port().into(),
            user: String::new(),
            password: String::new(),
            identity: String::new(),
            saved: None,
            pending: None,
            status: String::new(),
            error: None,
        }
    }
}

pub struct RemoteView<'a> {
    pub profiles: &'a mut Vec<RemoteProfile>,
    pub config_dirty: &'a mut bool,
    pub lang: Lang,
}

impl RemoteBrowser {
    fn poll(&mut self, lang: Lang) -> Option<ConnectedRemote> {
        let receiver = self.pending.as_ref()?;
        match receiver.try_recv() {
            Ok(Ok(connected)) => {
                self.pending = None;
                self.error = None;
                Some(connected)
            }
            Ok(Err(error)) => {
                self.pending = None;
                self.error = Some(error);
                None
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.error = Some(tr(lang, "The remote operation stopped unexpectedly.").into());
                None
            }
        }
    }

    fn start_connect(&mut self, ctx: &Context, req: ConnectRequest) {
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        self.status.clear();
        self.error = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(connect_remote(req));
            ctx.request_repaint();
        });
    }

    fn show_status(&self, ui: &mut Ui) {
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if !self.status.is_empty() {
            ui.weak(&self.status);
        }
    }

    fn login(
        &mut self,
        ui: &mut Ui,
        profiles: &mut Vec<RemoteProfile>,
        config_dirty: &mut bool,
        lang: Lang,
    ) -> Option<ConnectRequest> {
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
            });
            ui.add_space(4.0);
        }

        let previous = self.protocol;
        let mut is_sftp = self.protocol == Protocol::Sftp;
        let mut submit_connect = false;

        egui::Grid::new("remote_login")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label(label("Protocol"));
                ui.horizontal(|ui| {
                    if ui.selectable_label(!is_sftp, "FTP").clicked() && is_sftp {
                        is_sftp = false;
                        self.protocol = Protocol::Ftp;
                    }
                    if ui.selectable_label(is_sftp, "SFTP").clicked() && !is_sftp {
                        is_sftp = true;
                        self.protocol = Protocol::Sftp;
                    }
                    if !is_sftp {
                        ui.add_space(8.0);
                        ui.label(label("Encryption"));
                        let enc_text = match self.protocol {
                            Protocol::Ftp => label("None (Plain)"),
                            Protocol::Ftps => label("TLS (Explicit)"),
                            Protocol::FtpsImplicit => label("TLS (Implicit)"),
                            Protocol::Sftp => "",
                        };
                        egui::ComboBox::from_id_salt("ftp_encryption")
                            .selected_text(enc_text)
                            .width(132.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.protocol,
                                    Protocol::Ftp,
                                    label("None (Plain)"),
                                );
                                ui.selectable_value(
                                    &mut self.protocol,
                                    Protocol::Ftps,
                                    label("TLS (Explicit)"),
                                );
                                ui.selectable_value(
                                    &mut self.protocol,
                                    Protocol::FtpsImplicit,
                                    label("TLS (Implicit)"),
                                );
                            });
                    }
                });
                ui.end_row();

                if previous != self.protocol {
                    if self.port.trim().is_empty() || self.port.trim() == previous.port() {
                        self.port = self.protocol.port().into();
                    }
                    if self.user.is_empty() || self.user == "anonymous" {
                        self.user = if self.protocol != Protocol::Sftp {
                            "anonymous".into()
                        } else {
                            String::new()
                        };
                    }
                }

                ui.label(label("Host"));
                ui.horizontal(|ui| {
                    let h = crate::ui::dialogs::focused_text_edit(
                        ui,
                        egui::TextEdit::singleline(&mut self.host)
                            .desired_width(205.0)
                            .hint_text("example.com"),
                    );
                    if h.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_connect = true;
                    }
                    ui.add_space(4.0);
                    ui.label(label("Port"));
                    let p = ui.add(egui::TextEdit::singleline(&mut self.port).desired_width(54.0));
                    if p.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_connect = true;
                    }
                });
                ui.end_row();

                ui.label(label("User"));
                let u = ui.add(egui::TextEdit::singleline(&mut self.user).desired_width(305.0));
                if u.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit_connect = true;
                }
                ui.end_row();

                ui.label(label("Password"));
                let pw_hint = if self.protocol == Protocol::Sftp {
                    label("Password or key passphrase (optional)")
                } else {
                    ""
                };
                let pw = ui.add(
                    egui::TextEdit::singleline(&mut self.password)
                        .password(true)
                        .desired_width(305.0)
                        .hint_text(pw_hint),
                );
                if pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit_connect = true;
                }
                ui.end_row();

                if self.protocol == Protocol::Sftp {
                    ui.label(label("SSH key file"));
                    let k = ui.add(
                        egui::TextEdit::singleline(&mut self.identity)
                            .desired_width(305.0)
                            .hint_text(label("Optional · ~/.ssh/id_ed25519")),
                    );
                    if k.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit_connect = true;
                    }
                    ui.end_row();
                }
            });

        self.show_status(ui);

        let (connect, save) = dialog_buttons(ui, |ui| {
            let enabled = !self.host.trim().is_empty();
            let connect = (enabled && submit_connect)
                || ui
                    .add_enabled(enabled, egui::Button::new(label("Connect")))
                    .clicked();
            let save = ui
                .add_enabled(enabled, egui::Button::new(label("Save connection")))
                .clicked();
            if let Some(index) = self.saved.filter(|index| *index < profiles.len()) {
                if ui.small_button(label("Remove saved connection")).clicked() {
                    profiles.remove(index);
                    self.saved = None;
                    *config_dirty = true;
                }
            }
            (connect, save)
        });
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
        let password = std::mem::take(&mut self.password);
        let identity = if self.protocol == Protocol::Sftp {
            self.identity.clone()
        } else {
            String::new()
        };
        Some(ConnectRequest {
            protocol: self.protocol,
            host: self.host.trim().into(),
            port,
            user: self.user.clone(),
            password,
            identity,
        })
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        title: &str,
        options: RemoteView<'_>,
    ) -> (bool, Option<ConnectedRemote>) {
        let RemoteView {
            profiles,
            config_dirty,
            lang,
        } = options;
        let label = |key| tr(lang, key);
        if let Some(connected) = self.poll(lang) {
            return (false, Some(connected));
        }
        let mut open = true;
        let mut req = None;
        dialog_window(ctx, title)
            .id(egui::Id::new("remote_connect_dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(450.0)
            .max_width(460.0)
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                if self.pending.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(label("Working…"));
                    });
                    self.show_status(ui);
                } else {
                    req = self.login(ui, profiles, config_dirty, lang);
                }
            });
        if let Some(request) = req {
            self.start_connect(ctx, request);
        }
        (open, None)
    }
}
