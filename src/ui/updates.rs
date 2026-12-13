use crate::i18n::{message, tr, Lang};
use crate::storage::config::UpdateProxy;
use egui::{Context, OpenUrl};
use semver::Version;
use serde::Deserialize;
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError};

mod install;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_API: &str = "https://api.github.com/repos/sleekhan/velocommand/releases/latest";
const RELEASES: &str = "https://github.com/sleekhan/velocommand/releases";

#[derive(Default)]
pub(super) enum UpdateCheck {
    #[default]
    Idle,
    Checking(Receiver<Outcome>),
    Finished(Outcome),
}

pub(super) enum Outcome {
    UpToDate,
    NoRelease,
    Available {
        version: Version,
        release_url: String,
        download_url: Option<String>,
        digest: Option<[u8; 32]>,
        installation: Installation,
    },
    Failed,
}

pub(super) enum Installation {
    Unavailable,
    Downloading(Receiver<std::io::Result<install::PreparedUpdate>>),
    Ready(install::PreparedUpdate),
    Failed,
}

impl Installation {
    fn poll(&mut self) -> Option<Version> {
        let Self::Downloading(worker) = self else {
            return None;
        };
        match worker.try_recv() {
            Ok(Ok(update)) => {
                let version = update.version.clone();
                *self = Self::Ready(update);
                Some(version)
            }
            Ok(Err(error)) => {
                eprintln!("VeloCommand update preparation failed: {error}");
                *self = Self::Failed;
                None
            }
            Err(TryRecvError::Disconnected) => {
                *self = Self::Failed;
                None
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

impl UpdateCheck {
    pub(super) fn start(&mut self, ctx: &Context, proxy: &UpdateProxy) {
        if !matches!(self, Self::Checking(_)) && !self.has_pending_update() {
            let proxy = proxy.clone();
            *self = Self::Checking(super::startup::background(ctx, "update check", move || {
                check(&proxy)
            }));
        }
    }

    fn has_pending_update(&self) -> bool {
        matches!(
            self,
            Self::Finished(Outcome::Available {
                installation: Installation::Downloading(_) | Installation::Ready(_),
                ..
            })
        )
    }

    pub(super) fn poll(&mut self, ctx: &Context, proxy: &UpdateProxy) -> Option<Version> {
        if let Self::Checking(worker) = self {
            match worker.try_recv() {
                Ok(mut result) => {
                    if let Outcome::Available {
                        version,
                        download_url: Some(url),
                        digest: Some(digest),
                        installation,
                        ..
                    } = &mut result
                    {
                        if let Some(destination) = install::current_bundle() {
                            let (version, url, digest, proxy) =
                                (version.clone(), url.clone(), *digest, proxy.clone());
                            *installation = Installation::Downloading(super::startup::background(
                                ctx,
                                "update download",
                                move || {
                                    install::PreparedUpdate::download(
                                        destination,
                                        version,
                                        &url,
                                        digest,
                                        &proxy,
                                    )
                                },
                            ));
                        }
                    }
                    *self = Self::Finished(result);
                }
                Err(TryRecvError::Disconnected) => *self = Self::Finished(Outcome::Failed),
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Self::Finished(Outcome::Available { installation, .. }) = self {
            return installation.poll();
        }
        None
    }

    pub(super) fn install_on_exit(&mut self) {
        if let Self::Finished(Outcome::Available { installation, .. }) = self {
            installation.poll();
            if let Installation::Ready(update) =
                std::mem::replace(installation, Installation::Unavailable)
            {
                if let Err(error) = update.install() {
                    eprintln!("VeloCommand update installation failed: {error}");
                }
            }
        }
    }

    pub(super) fn show(&mut self, ctx: &Context, lang: Lang, proxy: &UpdateProxy) -> bool {
        let t = |key| tr(lang, key);
        let mut open = true;
        let mut close = false;
        let mut retry = false;
        egui::Window::new(t("Software Update"))
            .id(egui::Id::new("velocommand_software_update"))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .default_width(390.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(message(lang, "Installed version: {0}", &[CURRENT_VERSION]));
                ui.add_space(6.0);
                match self {
                    Self::Checking(_) | Self::Idle => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(t("Checking for updates…"));
                        });
                    }
                    Self::Finished(Outcome::UpToDate) => {
                        ui.label(t("VeloCommand is up to date."));
                    }
                    Self::Finished(Outcome::NoRelease) => {
                        ui.label(t("No public release is available yet."));
                    }
                    Self::Finished(Outcome::Available {
                        version,
                        release_url,
                        download_url,
                        installation,
                        ..
                    }) => {
                        ui.strong(message(
                            lang,
                            "Version {0} is available.",
                            &[&version.to_string()],
                        ));
                        match installation {
                            Installation::Downloading(_) => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(t("Downloading update…"));
                                });
                            }
                            Installation::Ready(_) => {
                                ui.label(t("The update will install when you quit VeloCommand."));
                            }
                            Installation::Failed | Installation::Unavailable
                                if download_url.is_some() =>
                            {
                                ui.label(t("Automatic installation is unavailable."));
                            }
                            _ => {}
                        }
                        if let Some(url) = download_url {
                            if ui.button(t("Download macOS DMG")).clicked() {
                                ctx.open_url(OpenUrl::new_tab(url.as_str()));
                            }
                        } else {
                            ui.label(t("This release has no DMG for your Mac."));
                        }
                        ui.hyperlink_to(t("View release on GitHub"), release_url.as_str());
                    }
                    Self::Finished(Outcome::Failed) => {
                        ui.label(t("Could not check for updates."));
                        ui.hyperlink_to(t("View releases on GitHub"), RELEASES);
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = ui.button(t("Close")).clicked();
                        if matches!(self, Self::Finished(_)) && !self.has_pending_update() {
                            retry = ui.button(t("Check Again")).clicked();
                        }
                    });
                });
            });
        if retry {
            self.start(ctx, proxy);
        }
        open && !close
    }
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

fn update_command(proxy: &UpdateProxy) -> Option<Command> {
    let mut command = curl(proxy)?;
    command.args([
        "--max-time",
        "15",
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
    match command.output() {
        Ok(output) if output.status.success() => {
            interpret_response(&output.stdout, CURRENT_VERSION, mac_arch())
        }
        _ => Outcome::Failed,
    }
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
        download_url: download.map(|(url, _)| url),
        digest,
        installation: Installation::Unavailable,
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
            download_url: Some(RELEASES.into()),
            digest: None,
            installation: Installation::Unavailable,
        });
        let available = height(&ctx, "velocommand_software_update", |ctx| {
            update.show(ctx, Lang::En, &UpdateProxy::Environment);
        });
        update = UpdateCheck::Finished(Outcome::UpToDate);
        let up_to_date = height(&ctx, "velocommand_software_update", |ctx| {
            update.show(ctx, Lang::En, &UpdateProxy::Environment);
        });
        let palette = super::super::theme::palette_by_name("Commander Dark");
        let about = height(&ctx, "about_velocommand", |ctx| {
            super::super::about::show(ctx, Lang::En, &palette);
        });

        assert!(
            up_to_date < available && available < 220.0 && about < 350.0,
            "up to date: {up_to_date}, available: {available}, about: {about}"
        );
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
                "assets": [
                    {"name": "VeloCommand-1.10.0-arm64.dmg", "state": "uploaded", "digest": format!("sha256:{}", "ab".repeat(32))},
                    {"name": "VeloCommand-1.10.0-x86_64.dmg", "state": "open"}
                ]
            })
        )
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
}
