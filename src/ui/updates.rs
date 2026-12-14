use crate::i18n::{message, tr, Lang};
use crate::storage::config::UpdateProxy;
use crate::ui::dialogs::dialog_window;
use egui::{Align, Button, Color32, Context, Layout, RichText};
use semver::Version;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError};

mod install;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_API: &str = "https://api.github.com/repos/sleekhan/velocommand/releases/latest";
const RELEASES: &str = "https://github.com/sleekhan/velocommand/releases";
const LATEST_PAGE: &str = "https://github.com/sleekhan/velocommand/releases/latest";

#[derive(Default)]
pub(super) enum UpdateCheck {
    #[default]
    Idle,
    Checking {
        worker: Receiver<Outcome>,
        notify: bool,
    },
    Finished(Outcome),
}

pub(super) enum Outcome {
    UpToDate,
    NoRelease,
    RateLimited,
    Available {
        version: Version,
        release_url: String,
        notes: String,
        download_url: Option<String>,
        digest: Option<[u8; 32]>,
        installation: Installation,
    },
    Failed,
}

pub(super) enum Installation {
    Idle,
    Installing(Receiver<std::io::Result<PathBuf>>),
    RestartPending(PathBuf),
    Failed,
}

pub(super) enum DialogAction {
    KeepOpen,
    Close,
    Skip(Version),
}

impl UpdateCheck {
    pub(super) fn start(&mut self, ctx: &Context, proxy: &UpdateProxy, notify: bool) {
        if !matches!(self, Self::Checking { .. }) && !self.has_pending_update() {
            let proxy = proxy.clone();
            let worker = super::startup::background(ctx, "update check", move || check(&proxy));
            *self = Self::Checking { worker, notify };
        }
    }

    fn has_pending_update(&self) -> bool {
        matches!(
            self,
            Self::Finished(Outcome::Available {
                installation: Installation::Installing(_) | Installation::RestartPending(_),
                ..
            })
        )
    }

    pub(super) fn poll(&mut self) -> Option<Version> {
        if let Self::Checking { worker, notify } = self {
            match worker.try_recv() {
                Ok(result) => {
                    let available = match &result {
                        Outcome::Available { version, .. } if *notify => Some(version.clone()),
                        _ => None,
                    };
                    *self = Self::Finished(result);
                    return available;
                }
                Err(TryRecvError::Disconnected) => *self = Self::Finished(Outcome::Failed),
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Self::Finished(Outcome::Available { installation, .. }) = self {
            let Installation::Installing(worker) = installation else {
                return None;
            };
            *installation = match worker.try_recv() {
                Ok(Ok(path)) => Installation::RestartPending(path),
                Ok(Err(error)) => {
                    eprintln!("VeloCommand update installation failed: {error}");
                    Installation::Failed
                }
                Err(TryRecvError::Disconnected) => Installation::Failed,
                Err(TryRecvError::Empty) => return None,
            };
        }
        None
    }

    pub(super) fn is_installing(&self) -> bool {
        matches!(
            self,
            Self::Finished(Outcome::Available {
                installation: Installation::Installing(_),
                ..
            })
        )
    }

    pub(super) fn restart_pending(&self) -> Option<&Path> {
        match self {
            Self::Finished(Outcome::Available {
                installation: Installation::RestartPending(path),
                ..
            }) => Some(path),
            _ => None,
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        lang: Lang,
        proxy: &UpdateProxy,
        busy: bool,
    ) -> DialogAction {
        let t = |key| tr(lang, key);
        let mut open = true;
        let mut close = false;
        let mut retry = false;
        let mut skip = None;
        let mut install_request = None;
        let pending = self.has_pending_update();
        let preferred_width =
            if !pending && matches!(self, Self::Finished(Outcome::Available { .. })) {
                680.0
            } else {
                470.0
            };
        let width = (ctx.screen_rect().width() - 40.0).clamp(180.0, preferred_width);
        let notes_height = (ctx.screen_rect().height() - 260.0).clamp(60.0, 210.0);
        let window = dialog_window(ctx, t("Software Update"))
            .id(egui::Id::new("velocommand_software_update"))
            .collapsible(false)
            .resizable(false)
            // Keep the width stable and let the content determine the height.
            .fixed_size([width, 0.0]);
        let window = if pending {
            window
        } else {
            window.open(&mut open)
        };
        window.show(ctx, |ui| {
            let heading = match &*self {
                Self::Idle => t("Check for Updates…").to_owned(),
                Self::Checking { .. } => t("Checking for updates…").to_owned(),
                Self::Finished(Outcome::UpToDate) => t("VeloCommand is up to date.").to_owned(),
                Self::Finished(Outcome::NoRelease) => t("No public release is available yet.").to_owned(),
                Self::Finished(Outcome::Available {
                    version,
                    installation: Installation::Installing(_),
                    ..
                }) => message(lang, "Updating to version {0}…", &[&version.to_string()]),
                Self::Finished(Outcome::Available {
                    installation: Installation::RestartPending(_),
                    ..
                }) => t("Update Ready").to_owned(),
                Self::Finished(Outcome::Available { version, .. }) => {
                    message(lang, "Version {0} is available.", &[&version.to_string()])
                }
                Self::Finished(Outcome::Failed | Outcome::RateLimited) => {
                    t("Could not check for updates.").to_owned()
                }
            };
            if matches!(self, Self::Checking { .. }) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.heading(&heading);
                });
            } else {
                ui.heading(heading);
            }
            ui.weak(message(lang, "Installed version: {0}", &[CURRENT_VERSION]));

            let mut release = None;
            match &*self {
                Self::Finished(Outcome::Available {
                    version,
                    release_url,
                    notes,
                    download_url,
                    digest,
                    installation,
                }) => {
                    ui.add_space(8.0);
                    match installation {
                        Installation::Installing(_) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(t("Downloading and installing the update…"));
                            });
                        }
                        Installation::RestartPending(_) => {
                            ui.label(t("The update is ready. VeloCommand will restart when work is finished."));
                        }
                        Installation::Idle | Installation::Failed => {
                            if !notes.trim().is_empty() {
                                ui.strong(t("Release Notes"));
                                egui::Frame::none()
                                    .fill(ui.visuals().extreme_bg_color)
                                    .stroke(ui.visuals().window_stroke)
                                    .rounding(7.0)
                                    .inner_margin(9.0)
                                    .show(ui, |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt("update_release_notes")
                                            .max_height(notes_height)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| ui.label(notes.as_str()));
                                    });
                                ui.add_space(6.0);
                            }
                            if matches!(installation, Installation::Failed) {
                                ui.colored_label(ui.visuals().error_fg_color, t("Could not install the update."));
                            }
                            let target = download_url.as_ref().zip(*digest).and_then(|(url, digest)| {
                                install::current_bundle().map(|destination| (destination, url, digest))
                            });
                            if target.is_some() {
                                if busy {
                                    ui.weak(t("Wait for background transfers to finish before updating."));
                                }
                            } else {
                                let reason = if download_url.is_some() {
                                    "Automatic installation is unavailable."
                                } else {
                                    "This release has no DMG for your Mac."
                                };
                                ui.label(t(reason));
                            }
                            release = Some((version, release_url, target));
                        }
                    }
                }
                Self::Finished(Outcome::Failed | Outcome::RateLimited) => {
                    ui.add_space(8.0);
                    if matches!(self, Self::Finished(Outcome::RateLimited)) {
                        ui.label(t("GitHub is limiting update checks. Try again later."));
                    }
                }
                _ => {}
            }
            if pending {
                return;
            }

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
                if let Some((version, release_url, target)) = release {
                    let install_clicked = ui
                        .add_enabled(!busy && target.is_some(), primary_button(t("Update & Restart")))
                        .clicked();
                    if let Some((destination, url, digest)) = target.filter(|_| install_clicked) {
                        install_request = Some((destination, version.clone(), url.clone(), digest));
                    }
                    close = ui.button(t("Later")).clicked();
                    if ui.button(t("View release on GitHub")).clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(release_url));
                    }
                    if ui.button(t("Skip This Version")).clicked() {
                        skip = Some(version.clone());
                    }
                } else {
                    close = ui.button(t("Close")).clicked();
                    if matches!(self, Self::Finished(Outcome::Failed | Outcome::RateLimited))
                        && ui.button(t("View releases on GitHub")).clicked()
                    {
                        ctx.open_url(egui::OpenUrl::new_tab(RELEASES));
                    }
                }
                if matches!(self, Self::Idle | Self::Finished(_)) {
                    let label = if matches!(self, Self::Idle) { "Check for Updates…" } else { "Check Again" };
                    retry = ui.button(t(label)).clicked();
                }
            });
        });
        if let Some((destination, version, url, digest)) = install_request {
            if let Self::Finished(Outcome::Available { installation, .. }) = self {
                let proxy = proxy.clone();
                *installation = Installation::Installing(super::startup::background(
                    ctx,
                    "install update",
                    move || {
                        install::PreparedUpdate::download(
                            destination,
                            version,
                            &url,
                            digest,
                            &proxy,
                        )?
                        .install()
                    },
                ));
            }
        }
        if retry {
            self.start(ctx, proxy, false);
        }
        if let Some(version) = skip {
            DialogAction::Skip(version)
        } else if self.has_pending_update() || (open && !close) {
            DialogAction::KeepOpen
        } else {
            DialogAction::Close
        }
    }
}

fn primary_button(label: &str) -> Button<'_> {
    Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(Color32::from_rgb(29, 78, 216))
        .stroke(egui::Stroke::NONE)
}

fn curl(proxy: &UpdateProxy) -> Option<Command> {
    if !proxy.is_valid() {
        return None;
    }
    let mut command = Command::new("/usr/bin/curl");
    command.args([
        "--disable",
        "--silent",
        "--proto",
        "=https",
        "--connect-timeout",
        "5",
        "--user-agent",
        concat!("VeloCommand/", env!("CARGO_PKG_VERSION")),
    ]);
    match proxy {
        UpdateProxy::Environment => {}
        UpdateProxy::Direct => {
            command.args(["--proxy", ""]);
        }
        UpdateProxy::Manual(address) => {
            command.args(["--proxy", address.trim(), "--noproxy", ""]);
        }
    }
    Some(command)
}

fn release_request(proxy: &UpdateProxy) -> Option<Command> {
    let mut command = curl(proxy)?;
    command.args([
        "--location",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "4",
        "--max-time",
        "15",
    ]);
    Some(command)
}

fn update_command(proxy: &UpdateProxy) -> Option<Command> {
    let mut command = release_request(proxy)?;
    command.args([
        "--max-filesize",
        "1048576",
        "--header",
        "Accept: application/vnd.github+json",
        "--write-out",
        "\n%{http_code}",
        LATEST_API,
    ]);
    Some(command)
}

fn check(proxy: &UpdateProxy) -> Outcome {
    let Some(mut command) = update_command(proxy) else {
        return Outcome::Failed;
    };
    let arch = mac_arch();
    match command.output() {
        Ok(output) if output.status.success() => {
            let outcome = interpret_response(&output.stdout, CURRENT_VERSION, arch);
            if matches!(outcome, Outcome::RateLimited) {
                check_latest_page(proxy, CURRENT_VERSION, arch).unwrap_or(outcome)
            } else {
                outcome
            }
        }
        _ => Outcome::Failed,
    }
}

fn check_latest_page(proxy: &UpdateProxy, installed: &str, arch: Option<&str>) -> Option<Outcome> {
    let output = release_request(proxy)?
        .args([
            "--head",
            "--output",
            "/dev/null",
            "--write-out",
            "%{http_code}\n%{url_effective}",
            LATEST_PAGE,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    interpret_latest_page(&output.stdout, installed, arch, |url, filename| {
        let output = release_request(proxy)?
            .args(["--fail", "--max-filesize", "4096"])
            .arg(format!("{url}.sha256"))
            .output()
            .ok()?;
        output.status.success().then_some(())?;
        release_checksum(&output.stdout, filename)
    })
}

fn interpret_latest_page(
    response: &[u8],
    installed: &str,
    arch: Option<&str>,
    checksum: impl FnOnce(&str, &str) -> Option<[u8; 32]>,
) -> Option<Outcome> {
    let (status, url) = std::str::from_utf8(response).ok()?.split_once('\n')?;
    if status == "404" && url == LATEST_PAGE {
        return Some(Outcome::NoRelease);
    }
    if status != "200" {
        return None;
    }
    // Only accept a stable version tag from this repository's release page.
    let tagged_version = url.strip_prefix(&format!("{RELEASES}/tag/v"))?;
    let version = Version::parse(tagged_version).ok()?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return None;
    }
    if !version
        .cmp_precedence(&Version::parse(installed).ok()?)
        .is_gt()
    {
        return Some(Outcome::UpToDate);
    }
    let download_url = arch.map(|arch| {
        let filename = format!("VeloCommand-{version}-{arch}.dmg");
        (
            format!("{RELEASES}/download/v{version}/{filename}"),
            filename,
        )
    });
    let digest = download_url
        .as_ref()
        .and_then(|(url, filename)| checksum(url, filename));
    Some(Outcome::Available {
        version,
        release_url: url.to_string(),
        notes: String::new(),
        download_url: download_url.map(|(url, _)| url),
        digest,
        installation: Installation::Idle,
    })
}

fn release_checksum(response: &[u8], filename: &str) -> Option<[u8; 32]> {
    if response.len() > 4096 {
        return None;
    }
    let mut fields = std::str::from_utf8(response).ok()?.split_ascii_whitespace();
    let mut digest = [0; 32];
    hex::decode_to_slice(fields.next()?, &mut digest).ok()?;
    if fields.next()?.trim_start_matches('*') != filename || fields.next().is_some() {
        return None;
    }
    Some(digest)
}

fn mac_arch() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("arm64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        // An Intel build may be running under Rosetta on Apple Silicon.
        let apple_silicon = Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.optional.arm64"])
            .output()
            .is_ok_and(|output| output.status.success() && output.stdout == b"1\n");
        Some(if apple_silicon { "arm64" } else { "x86_64" })
    } else {
        None
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    digest: Option<String>,
}

fn interpret_response(response: &[u8], current_version: &str, arch: Option<&str>) -> Outcome {
    let Some(status_start) = response.iter().rposition(|&byte| byte == b'\n') else {
        return Outcome::Failed;
    };
    let body = &response[..status_start];
    match &response[status_start + 1..] {
        b"404" => return Outcome::NoRelease,
        b"200" => {}
        b"429" => return Outcome::RateLimited,
        b"403"
            if body
                .windows(b"rate limit".len())
                .any(|part| part == b"rate limit") =>
        {
            return Outcome::RateLimited;
        }
        _ => return Outcome::Failed,
    }
    let (Ok(release), Ok(installed)) = (
        serde_json::from_slice::<Release>(body),
        Version::parse(current_version),
    ) else {
        return Outcome::Failed;
    };
    let tag = release.tag_name;
    let Ok(version) = Version::parse(tag.strip_prefix('v').unwrap_or(&tag)) else {
        return Outcome::Failed;
    };
    if release.draft || release.prerelease || !version.pre.is_empty() {
        return Outcome::NoRelease;
    }
    if !version.cmp_precedence(&installed).is_gt() {
        return Outcome::UpToDate;
    }

    let download = arch.and_then(|arch| {
        let filename = format!("VeloCommand-{version}-{arch}.dmg");
        release
            .assets
            .iter()
            .find(|asset| asset.name == filename && asset.state == "uploaded")
            .map(|asset| (format!("{RELEASES}/download/{tag}/{filename}"), asset))
    });
    let digest = download.as_ref().and_then(|(_, asset)| {
        let mut digest = [0; 32];
        hex::decode_to_slice(
            asset.digest.as_deref()?.strip_prefix("sha256:")?,
            &mut digest,
        )
        .ok()?;
        Some(digest)
    });
    Outcome::Available {
        version,
        release_url: format!("{RELEASES}/tag/{tag}"),
        notes: release.body.unwrap_or_default(),
        download_url: download.map(|(url, _)| url),
        digest,
        installation: Installation::Idle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn update_and_about_windows_fit_their_content() {
        fn height(ctx: &Context, id: &str, mut show: impl FnMut(&Context)) -> f32 {
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 700.0),
                    )),
                    ..Default::default()
                };
                let _ = ctx.run(input, &mut show);
            }
            ctx.memory(|memory| memory.area_rect(egui::Id::new(id)))
                .unwrap()
                .height()
        }

        let ctx = Context::default();
        let mut update = UpdateCheck::Finished(Outcome::Available {
            version: Version::new(2, 0, 0),
            release_url: RELEASES.into(),
            notes: String::new(),
            download_url: Some(RELEASES.into()),
            digest: None,
            installation: Installation::Idle,
        });
        let available = height(&ctx, "velocommand_software_update", |ctx| {
            update.show(ctx, Lang::En, &UpdateProxy::Environment, false);
        });
        update = UpdateCheck::Finished(Outcome::UpToDate);
        let up_to_date = height(&ctx, "velocommand_software_update", |ctx| {
            update.show(ctx, Lang::En, &UpdateProxy::Environment, false);
        });
        let palette = super::super::theme::palette_by_name("Commander Dark");
        let about = height(&ctx, "about_velocommand", |ctx| {
            super::super::about::show(ctx, Lang::En, &palette, &Default::default());
        });

        assert!(
            up_to_date < available && available < 220.0 && about < 350.0,
            "up to date: {up_to_date}, available: {available}, about: {about}"
        );
    }

    #[test]
    fn release_notes_keep_actions_visible_in_the_footer() {
        for (width, lang) in [
            (840.0, Lang::En),
            (840.0, Lang::Ko),
            (840.0, Lang::Ja),
            (840.0, Lang::ZhHans),
            (840.0, Lang::ZhHant),
            (340.0, Lang::Ko),
        ] {
            let ctx = Context::default();
            ctx.set_fonts(crate::ui::fonts::load_fonts(None, lang));
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 480.0));
            let mut update = UpdateCheck::Finished(Outcome::Available {
                version: Version::new(2, 0, 0),
                release_url: RELEASES.into(),
                notes: "Improved file browsing and permissions.\n".repeat(50),
                download_url: None,
                digest: None,
                installation: Installation::Idle,
            });
            let mut render = || {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        update.show(ctx, lang, &UpdateProxy::Environment, false);
                    },
                )
            };
            for _ in 0..2 {
                render();
            }
            let output = render();
            let bounds = |key| {
                let label = tr(lang, key);
                let (clip, rect) = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.job.text == label => Some((
                            shape.clip_rect,
                            text.galley.rect.translate(text.pos.to_vec2()),
                        )),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label} at width {width}"));
                assert!(
                    screen.contains_rect(rect) && clip.contains_rect(rect),
                    "clipped {label} at width {width}: {rect:?}"
                );
                rect
            };
            let notes = bounds("Release Notes");
            let primary = bounds("Update & Restart");
            for action in [
                "Later",
                "View release on GitHub",
                "Skip This Version",
                "Check Again",
            ] {
                let rect = bounds(action);
                assert!(rect.top() > notes.bottom());
                assert!(!rect.intersects(primary));
                if width == 840.0 {
                    assert!(rect.right() < primary.left());
                    assert!((rect.center().y - primary.center().y).abs() <= 1.0);
                }
            }
        }
    }

    #[test]
    fn uses_the_selected_proxy_mode_for_the_update_request() {
        for (proxy, extra_args) in [
            (UpdateProxy::Environment, vec![]),
            (UpdateProxy::Direct, vec!["--proxy", ""]),
            (
                UpdateProxy::Manual(" http://proxy.example:8080 ".into()),
                vec!["--proxy", "http://proxy.example:8080", "--noproxy", ""],
            ),
            (
                UpdateProxy::Manual("socks5h://[::1]:1080".into()),
                vec!["--proxy", "socks5h://[::1]:1080", "--noproxy", ""],
            ),
        ] {
            let command = update_command(&proxy).unwrap();
            let args: Vec<_> = command
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            assert_eq!(args.last(), Some(&LATEST_API));
            if extra_args.is_empty() {
                assert!(!args.contains(&"--proxy") && !args.contains(&"--noproxy"));
            } else {
                assert!(args
                    .windows(extra_args.len())
                    .any(|window| window == extra_args));
            }
        }

        for address in [
            "",
            "proxy.example:8080",
            "ftp://proxy.example:21",
            "http://user:password@proxy.example:8080",
            "https://proxy.example:0",
            "http://proxy.example:65536",
            "socks5h://proxy.example/path",
        ] {
            assert!(update_command(&UpdateProxy::Manual(address.into())).is_none());
        }
    }

    fn response(tag: &str, prerelease: bool) -> String {
        format!(
            "{}\n200",
            json!({
                "tag_name": tag,
                "draft": false,
                "prerelease": prerelease,
                "body": "Improved file browsing",
                "assets": [
                    {"name": "VeloCommand-1.10.0-arm64.dmg", "state": "uploaded", "digest": format!("sha256:{}", "ab".repeat(32))},
                    {"name": "VeloCommand-1.10.0-x86_64.dmg", "state": "open"}
                ]
            })
        )
    }

    #[test]
    fn new_release_notifies_once_at_startup_and_waits_for_user_action() {
        let (sender, worker) = std::sync::mpsc::channel();
        let result = interpret_response(
            response("v1.10.0", false).as_bytes(),
            "1.9.0",
            Some("arm64"),
        );
        assert!(sender.send(result).is_ok());
        let mut update = UpdateCheck::Checking {
            worker,
            notify: true,
        };
        assert_eq!(update.poll(), Some(Version::new(1, 10, 0)));
        assert!(matches!(&update, UpdateCheck::Finished(Outcome::Available {
            notes, installation: Installation::Idle, ..
        }) if notes == "Improved file browsing"));
        assert_eq!(update.poll(), None);
        assert!(update.restart_pending().is_none());
    }

    #[test]
    fn restart_is_requested_only_after_installation_succeeds() {
        let path = PathBuf::from("/Applications/VeloCommand.app");
        for result in [
            Err(std::io::Error::other("installation failed")),
            Ok(path.clone()),
        ] {
            let (sender, worker) = std::sync::mpsc::channel();
            let mut update = UpdateCheck::Finished(Outcome::Available {
                version: Version::new(2, 0, 0),
                release_url: RELEASES.into(),
                notes: String::new(),
                download_url: None,
                digest: None,
                installation: Installation::Installing(worker),
            });
            update.poll();
            assert!(update.is_installing());
            assert!(update.restart_pending().is_none());
            let successful = result.is_ok();
            assert!(sender.send(result).is_ok());
            update.poll();
            assert!(!update.is_installing());
            assert_eq!(
                update.restart_pending(),
                successful.then_some(path.as_path())
            );
        }
    }

    #[test]
    fn compares_versions_numerically_and_uses_the_uploaded_dmg_for_the_mac() {
        let response = response("v1.10.0", false);
        let arm = interpret_response(response.as_bytes(), "1.9.0", Some("arm64"));
        assert!(
            matches!(arm, Outcome::Available { download_url: Some(url), digest: Some(digest), .. }
            if url == format!("{RELEASES}/download/v1.10.0/VeloCommand-1.10.0-arm64.dmg") && digest == [0xab; 32])
        );
        let intel = interpret_response(response.as_bytes(), "1.9.0", Some("x86_64"));
        assert!(matches!(
            intel,
            Outcome::Available {
                download_url: None,
                ..
            }
        ));
        for installed in ["1.10.0", "2.0.0"] {
            assert!(matches!(
                interpret_response(response.as_bytes(), installed, Some("arm64")),
                Outcome::UpToDate
            ));
        }
    }

    #[test]
    fn distinguishes_missing_stable_releases_from_failed_checks() {
        for response in [String::from("{}\n404"), response("v2.0.0-beta.1", true)] {
            assert!(matches!(
                interpret_response(response.as_bytes(), "1.0.0", Some("arm64")),
                Outcome::NoRelease
            ));
        }
        for response in [
            String::from("{}\n403"),
            String::from("{}\n200"),
            response("../bad", false),
        ] {
            assert!(matches!(
                interpret_response(response.as_bytes(), "1.0.0", Some("arm64")),
                Outcome::Failed
            ));
        }
    }

    #[test]
    fn rate_limited_checks_can_use_the_public_release_and_checksum() {
        for response in [
            b"{\"message\":\"API rate limit exceeded\"}\n403".as_slice(),
            b"{}\n429",
        ] {
            assert!(matches!(
                interpret_response(response, "0.1.8", Some("arm64")),
                Outcome::RateLimited
            ));
        }

        let page = format!("200\n{RELEASES}/tag/v0.1.8");
        assert!(matches!(
            interpret_latest_page(page.as_bytes(), "0.1.8", Some("arm64"), |_, _| {
                panic!("an installed release does not need a checksum")
            }),
            Some(Outcome::UpToDate)
        ));
        let newer =
            interpret_latest_page(page.as_bytes(), "0.1.7", Some("arm64"), |url, filename| {
                assert_eq!(filename, "VeloCommand-0.1.8-arm64.dmg");
                assert_eq!(url, format!("{RELEASES}/download/v0.1.8/{filename}"));
                release_checksum(
                    format!("{}  {filename}\n", "ab".repeat(32)).as_bytes(),
                    filename,
                )
            });
        assert!(
            matches!(newer, Some(Outcome::Available { digest: Some(digest), .. }) if digest == [0xab; 32])
        );

        for redirect in [
            "https://other.example/sleekhan/velocommand/releases/tag/v0.1.8",
            "https://github.com/sleekhan/something-else/releases/tag/v0.1.8",
            "https://github.com/sleekhan/velocommand/releases/tag/v0.1.8-beta.1",
            "https://github.com/sleekhan/velocommand/releases/tag/v0.1.8?download=1",
        ] {
            assert!(interpret_latest_page(
                format!("200\n{redirect}").as_bytes(),
                "0.1.7",
                Some("arm64"),
                |_, _| { panic!("invalid redirects must not trigger checksum downloads") },
            )
            .is_none());
        }

        assert!(release_checksum(
            format!("{}  VeloCommand-0.1.8-x86_64.dmg\n", "ab".repeat(32)).as_bytes(),
            "VeloCommand-0.1.8-arm64.dmg",
        )
        .is_none());
        assert!(release_checksum(
            b"invalid  VeloCommand-0.1.8-arm64.dmg",
            "VeloCommand-0.1.8-arm64.dmg"
        )
        .is_none());
    }
}
