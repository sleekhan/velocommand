# VeloCommand — A Rust-based dual-pane file manager for macOS

**English** · [한국어](README.ko.md) · [MIT License](LICENSE)

VeloCommand brings the core workflows of Total Commander to macOS. It is written in Rust, builds for Apple Silicon and Intel, and integrates with Finder Services, Quick Look, drag and drop, and the macOS Trash.

## Key features

- **Dual panes and tabs** — Drag the center divider to adjust the pane widths. Switch panes with `Tab`, open or close tabs with `⌘ T` and `⌘ W`, and swap panes with `⌘ U`. Each pane has its own tabs, history, and editable path bar.
- **Volumes and navigation** — Jump to common folders and mounted volumes from the volume bar. Open bookmarks with `⌘ D`, history with `⌥ ↓`, and directory trees with `⌘ ⇧ T`. Use `⌘ S` to focus the quick filter.
- **Selection** — Toggle selection with `Space`, select or deselect by wildcard with `+` and `-`, invert with `*`, or select all with `⌘ A`. Use `Shift`-click to select a range. Save selections to a file or restore the previous selection with `/`.
- **File operations**
  - **`F3` View** — Open images, text with automatic encoding detection, or a hexadecimal preview. `⌘ Q` previews the focused item in the opposite pane.
  - **`F4` Edit** — Open a file in the configured external editor. `⇧ F4` creates a new file for editing.
  - **`F5` Copy and `F6` Move** — Choose how to handle existing destination files, or queue a transfer in the background. `⇧ F6` renames an item in place.
  - **`F7` New folder** — Create nested paths such as `a/b/c` or multiple folders separated by `|`.
  - **`Delete` or `F8`** — Move the selected files or folders to the macOS Trash. `⇧ Delete` or `⇧ F8` opens the permanent deletion confirmation.
- **Search and batch tools** — Find files by name, text, size, or modification date (`⌥ F7` or `⇧ ⌘ F`). Search inside ZIP, JAR, EPUB, and supported TAR archives, or open local results in a separate tab. Find duplicate files with SHA-256 verification (`⇧ ⌘ D`). Rename multiple files with masks, counters, regular expressions, and a live preview (`⌘ M`).
- **Compare and synchronize** — Compare text line by line, edit UTF-8 files and compare them again, or find the first differing byte in binary and large files. Compare folders recursively and choose the direction of synchronization.
- **Archives and utilities** — Browse archives and preview entries with `F3`. Create ZIP, TAR, TAR.GZ, and 7-Zip archives with `⌥ F5`. Extract archives with `⌥ F9`. macOS archive tools also support browsing and extracting formats such as RAR, CAB, XAR, and CPIO. Split or join files, calculate CRC32, MD5, and SHA-256, edit permissions, and encode or decode UUE and Base64.
- **Remote connections** — Open FTP, FTPS, or SFTP with `⌥ F2`. Save connection profiles, browse remote folders, and transfer files. SFTP uses OpenSSH keys or an SSH agent and checks the server against `known_hosts`. Open SMB shares through Finder from the Commands menu.
- **Nearby device sending (VeloDrop)** — Send the selected files or folders to a nearby device with **Commands → Send with VeloDrop...** (`⇧ ⌘ V`) or the right-click menu. The dialog lists devices discovered by [VeloDrop](https://github.com/sleekhan/velodrop) over mDNS, controls its background daemon, approves or rejects incoming transfers, and opens the received-files folder. It reads VeloDrop's `~/.velodrop/` state and shells out to the `velodrop` CLI for sends (auto-detected from `PATH` or `VeloDrop.app`; override in **Preferences → Connections**).
- **Web development** — **Commands → Web Development...** (`⇧ ⌘ W`) detects the Node/Vite/Next.js/Vue/Angular or static-HTML project governing the active folder (including parents), its package manager and Git branch, runs `package.json` scripts or installs dependencies with a live output log, opens the dev-server URL it prints in the browser, and serves a loopback-only static preview (`127.0.0.1`, auto or fixed port) with directory listings.
- **Views and preferences** — Use thumbnails (`⇧ ⌘ F1`), the detailed list (`⇧ ⌘ F2`), the brief list (`⇧ ⌘ F3`), or a flat view of files in subfolders (`⇧ ⌘ B`). Open Preferences with `⌘ ,` to configure columns, icons, transfer defaults, or connections. Choose from 12 themes and use the interface in English, Korean, Japanese, Simplified Chinese, or Traditional Chinese.

## Source layout

```text
src/
├── main.rs             # App entry point, Finder handlers, and embedded icon
├── lib.rs              # Library entry point
├── core/               # File operations, archives, search, comparison, and transfers
├── storage/            # Preferences, saved tabs, bookmarks, and connection profiles
├── platform/           # AppKit and Finder integration
├── i18n/               # Locale selection and translation catalog
└── ui/                 # Panels, menus, settings, previews, and themes
scripts/                # App, DMG, and installation scripts
macos/                  # Bundle metadata, icons, and localized Finder Services
.github/workflows/      # macOS build and test workflow
```

## Build with Docker or native macOS tools

`scripts/build-docker.sh` builds the Rust executable and assembles `dist/VeloCommand.app`. It uses Docker with osxcross when the Docker daemon is available. On macOS it can also build natively with Rust, Xcode Command Line Tools, and Python 3 with Pillow. Set `VELOCOMMAND_BUILD_BACKEND=docker` or `VELOCOMMAND_BUILD_BACKEND=native` to choose a backend explicitly.

```bash
# Build the Apple Silicon app
make build
# or
./scripts/build-docker.sh aarch64-apple-darwin

# Build the Intel app
make build-intel

# Package the Apple Silicon app as dist/VeloCommand-0.1.4-arm64.dmg
make dmg

# Run tests in Docker
make test
```

The native Intel build requires Rust’s `x86_64-apple-darwin` target. To package the Intel app after building it, run `./scripts/build-dmg.sh x86_64`.

## GitHub Actions

Pushes to `main` and pushes of `v*` tags run only the Apple Silicon and Intel tests. Pull requests and manual **macOS build** runs also build the app. Download the matching DMG and SHA-256 checksum from the workflow run’s **Artifacts** section.

For a manual build, enter a `version` such as `1.2.3` to set the app version and DMG filename for that run. Leave it blank to use the version from `Cargo.toml`. When publishing from an existing tag, the tag supplies the version.

## Software updates

VeloCommand checks for stable releases at launch. When a new version is available, it shows the release notes and offers **Update & Restart**, **Later**, or **Skip This Version**. **Update & Restart** downloads the DMG, verifies its SHA-256 digest and app signature, installs the update, and relaunches VeloCommand. You can also check from **Help → Check for Updates…** or **About VeloCommand**.

In **Preferences → Connections**, you can turn off checks at startup and set the proxy used for update checks and downloads. You can use the process environment, connect directly, or enter an HTTP, HTTPS, or SOCKS5 proxy URL without credentials.

To publish an update, open **Actions → macOS build → Run workflow**, select `main`, enter a `version` such as `1.1.0`, and select `publish`. You can also run `gh workflow run macos-build.yml --ref main -f version=1.1.0 -f publish=true`. After both builds pass, the workflow creates `v1.1.0` at the built commit or reuses the tag if it already points to that commit. It then publishes both DMGs and their SHA-256 checksums to [GitHub Releases](https://github.com/sleekhan/velocommand/releases).

## Installation and Finder integration

Open the DMG and drag **VeloCommand.app** to **Applications** in the **VeloCommand Installer** window.

```bash
# Install in /Applications and register Finder Services
make install
# or
./scripts/install-macos.sh
```

1. **Open With** — In Finder, open a folder or supported archive with VeloCommand.
2. **Services** — In Finder’s context menu, choose **Services → Open in VeloCommand**.
3. **Drag and drop** — Drop a file or folder onto the VeloCommand window to open its location.
4. **Terminal** — Run `open -a VeloCommand ~/Documents` to open a folder.

macOS saves the main window’s position and size for the next launch. **Help → About VeloCommand** lists common shortcuts and Finder integration options.

## Startup diagnostics

The active tabs, fonts, and volumes load in the background. Inactive tabs load their file lists when selected. To log AppKit initialization, first-frame preparation, and background work, launch from Terminal.

```bash
VELOCOMMAND_STARTUP_TRACE=1 ./dist/VeloCommand.app/Contents/MacOS/velocommand
```

## Total Commander compatibility

VeloCommand supports the file-management workflows listed above. Windows WCX, WDX, WFX, and WLX binary plugins, legacy parallel-port transfers, and dedicated USB transfer cables require separate ports. File search currently starts from one folder at a time.

## License

VeloCommand is distributed under the [MIT License](LICENSE).
