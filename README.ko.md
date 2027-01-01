# VeloCommand — macOS용 Rust 기반 Total Commander 파일 관리자

[English](README.md) · **한국어** · [MIT 라이선스](LICENSE)

Windows **Total Commander (ghisler.com)**의 핵심 기능과 파워 도구를 **Rust**로 구현한 네이티브 macOS 듀얼 패널 파일 관리자입니다.
Docker 또는 macOS 네이티브 도구로 Apple Silicon 및 Intel용 앱 번들을 빌드하며, **Finder 연동(Services / 드래그 앤 드롭 / 휴지통 / Reveal in Finder)**을 지원합니다.

## 주요 기능 (Total Commander 기능 매핑)

- **듀얼 패널 & 멀티 탭 (`Tab`, `⌘ T`, `⌘ W`)**: 좌/우 독립 멀티 탭, 탭 잠금(`*`), 패널 교환(`⌘ U`), 대상=원본 맞추기, 앞/뒤 방문 기록(`⌘ [`/`⌘ ]`), 편집 가능한 경로 표시줄을 지원합니다. 가운데 구분선을 드래그해 좌우 패널 너비를 조정할 수 있습니다.
- **드라이브 / 볼륨 바**: `/`, `~`, Desktop, Documents, Downloads, Applications, `/Volumes/*` 원클릭 이동 및 실시간 남은 디스크 용량 표시
- **고전 Total Commander 선택 & 필터 모델**:
  - `Space`로 항목 선택 토글 + 폴더 실시간 용량 계산 + 커서 자동 이동
  - 그룹 선택(`+`) / 해제(`-`) / 반전(`*`) / 전체 선택(`⌘ A`) / 와일드카드 필터(`*.rs;*.toml`)
  - 폴더 비교 새 파일 자동 마킹 (`Mark → Compare Directories`)
- **하단 기능키 바 (`F3`–`F8`)**:
  - **`F3` 보기 (Lister)**: 텍스트(UTF-8/EUC-KR 등 인코딩 자동 감지 + 줄 필터 검색), 16진수 Hex 뷰어, 이미지 뷰어
  - **`F4` 편집**: 외부 에디터로 열기 (VeloPad 자동 감지 또는 환경설정에서 지정), `⇧ F4` 새 파일 생성 후 편집
  - **`F5` 복사 / `F6` 이동**: 덮어쓰기/건너뛰기/자동 이름변경 정책 지원, `⇧ F6` 제자리 이름 바꾸기
  - **`F7` 새 폴더**: 중첩 경로(`a/b/c`) 및 `|` 구분 다중 폴더 동시 생성
  - **`Delete` 또는 `F8`**로 선택한 파일과 폴더를 macOS 휴지통으로 이동합니다. `⇧ Delete` 또는 `⇧ F8`은 영구 삭제 확인 창을 엽니다.
- **파워 도구**:
  - **일괄 이름 바꾸기 (`⌘ M`, Multi-Rename Tool)**: `[N]`, `[N1-5]`, `[E]`, `[C]` 카운터, `[YMD]`, `[hms]`, `[P]` 마스크, 정규식 찾기/바꾸기, 대소문자 변환, 충돌 감지, 실시간 미리보기, 실행 취소(Undo)
  - **파일 찾기 (`⌥ F7` / `⇧ ⌘ F`)**: 와일드카드/정규식 파일명 검색, 파일 내부 텍스트/정규식 검색, 용량/수정일 범위 필터, ZIP/JAR/EPUB/TAR/TAR.GZ 내부 검색, 결과에서 바로 이동/보기 및 로컬 결과를 별도 탭으로 열기
  - **중복 파일 찾기 (`⇧ ⌘ D`)**: 용량 그룹화 + SHA-256 검증으로 바이트 단위 중복 탐지, 절약 가능 용량 표시, 결과 즉시 이동/선택
  - **내용 비교 (Compare By Content)**: 좌우 줄 단위 텍스트 비교, 내장 UTF-8 편집 및 저장 후 다시 비교, 바이너리와 대용량 파일의 첫 불일치 바이트 표시
  - **폴더 동기화 (Synchronize Dirs)**: 재귀/내용 비교/빈 폴더 포함, 방향별(`==>`, `<==`, `=`) 선택 동기화
  - **아카이브 가상 탐색 & 압축/해제 (`⌥ F5` / `⌥ F9`)**: `.zip`, `.tar`, `.tar.gz`, `.tgz`, `.tar.bz2`, `.tar.xz`, `.tar.zst`, `.jar`, `.epub` 내부를 폴더처럼 `Enter`로 탐색 및 ZIP/TAR/TAR.GZ 압축/풀기. macOS 시스템 아카이브 도구로 7-Zip 압축을 만들고 7Z/RAR/CAB/XAR/CPIO를 탐색하거나 해제할 수 있습니다. 아카이브 내부 파일도 `F3`로 바로 보기
  - **파일 분할 & 합치기**: 대용량 파일 `.001`/`.002` 분할 및 복원
  - **체크섬 계산 & 검증**: CRC32 / MD5 / SHA-256 동시 계산 및 해시 일치 검증
  - **속성 & 권한**: `⌥ Enter` 파일/폴더 상세 속성(재귀 용량, 소유자, 그룹, 시각), `rwx`/8진수 권한 편집 및 재귀 적용
  - **UUE / Base64 인코딩·디코딩 (`⇧ ⌘ E`)**: uuencode 및 MIME Base64 양방향 변환
  - **빠른 미리보기 (`⌘ Q`, Quick View)**: 반대쪽 패널에서 커서 아래 파일/이미지/폴더 정보를 미리 봅니다. 파일 메뉴의 macOS 빠른 보기는 Quick Look을 사용합니다.
  - **즐겨찾기 폴더 (`⌘ D`, Directory Hotlist)**, **방문 기록 (`⌥ ↓`)**, **사용자 정의 명령**, **작업 기록(Operation Log)** 및 **하단 명령줄 바** (`cd` 및 쉘 명령 실행 + 출력창 + macOS Terminal 바로 열기)
  - **FTP / FTPS / SFTP (`⌥ F2`)**: 프로토콜을 선택하여 접속하고, 원격 폴더를 탐색하거나 생성·삭제하고, 이름 변경 및 파일 다운로드/업로드를 실행합니다. FTP와 명시적 FTPS는 기본 포트 21, 암시적 FTPS는 990, SFTP는 22를 사용합니다. FTPS는 macOS 시스템 curl의 TLS 인증서 검증을 사용합니다. SFTP는 macOS OpenSSH의 기본 키, `ssh-agent`, 또는 화면에서 입력한 SSH 키 파일 경로를 사용합니다. 최초 접속 전에 서버 지문을 확인하고 SSH `known_hosts`에 등록하세요. 연결을 저장하면 호스트, 포트, 사용자명 및 키 파일 경로를 다시 불러올 수 있습니다. SFTP의 앱 내 암호 입력은 지원하지 않습니다.
  - **파일 목록 표시**: 도구 모음의 톱니바퀴 또는 환경설정에서 파일 유형 아이콘을 표시하거나 숨길 수 있습니다. `⇧ ⌘ F3`은 이름 위주의 간단히 보기로 전환하고, 목록 또는 썸네일에서 `Shift` 클릭으로 범위를 선택합니다.
  - **SMB 서버 연결**: 명령 메뉴에서 `smb://서버/공유`를 열면 Finder가 로그인과 마운트를 처리합니다. 볼륨 표시줄을 새로고침해 연결된 공유를 열 수 있습니다.
  - **주변 기기 전송 (VeloDrop, `⇧ ⌘ V`)**: 명령 메뉴의 "VeloDrop으로 전송..." 또는 우클릭 메뉴로 선택한 파일·폴더를 [VeloDrop](https://github.com/sleekhan/velodrop)이 mDNS로 찾은 주변 기기에 보냅니다. 백그라운드 데몬 상태·시작·중지, 수신 전송 승인/거부, 수신 파일 폴더 열기를 한 대화상자에서 처리하며, `~/.velodrop/` 상태 파일을 읽고 실제 전송은 `velodrop` CLI를 호출합니다(CLI는 `PATH` 또는 `VeloDrop.app`에서 자동 감지, 환경설정 → 연결에서 경로 지정 가능).
  - **웹 개발 (`⇧ ⌘ W`)**: 활성 폴더(상위 폴더 포함)를 지배하는 Node/Vite/Next.js/Vue/Angular 또는 정적 HTML 프로젝트, 패키지 매니저, Git 브랜치를 감지하고, `package.json` 스크립트 실행·의존성 설치를 실시간 출력 로그와 함께 보여주며, 개발 서버가 출력한 URL을 브라우저로 열고, `127.0.0.1` 전용 정적 미리보기 서버(자동/고정 포트, 디렉터리 목록 포함)를 제공합니다.
  - **디렉터리 트리 (`⌘ ⇧ T`)**: 지연 로딩과 숨김 파일 규칙을 지원하며, 환경설정에서 좌우 패널의 트리를 개별 표시할 수 있습니다.
  - **백그라운드 전송 (`⌘ ⇧ J`)**: F5/F6 대화상자의 "Run in background"로 복사/이동을 큐에 넣고 계속 작업, 진행/완료/오류 상태 표시
- **보기 모드 & 선택 관리**:
  - **썸네일 보기 (`⇧ ⌘ F1`)** / **자세히 목록 (`⇧ ⌘ F2`)**: 이미지 썸네일 캐시, 크기 조절(환경설정)
  - **브랜치 보기 (`⇧ ⌘ B`)**: 현재 폴더의 모든 하위 파일을 평면 목록으로 표시하고, 보기 메뉴에서 선택한 폴더만 펼칠 수 있습니다.
  - **선택 스냅샷 복원 (`/`)**: 삭제/이동 직전 선택을 되돌리기, **선택 저장/불러오기** 지원
  - **빠른 필터 포커스 (`⌘ S`)**: 현재 패널의 필터 입력으로 즉시 이동
- **환경설정 (`⌘ ,`)**: 모양, 파일 목록, 열 구성, 패널 및 탐색, 파일 작업, 보기 및 편집, 연결을 왼쪽에서 선택합니다. 열 표시·너비, 복사/이동 기본 동작, 명령줄과 기능 버튼 표시, 저장된 FTP/FTPS/SFTP 연결을 편집할 수 있습니다. 변경 사항은 적용 또는 확인을 눌러 저장합니다.
- **테마 & 다국어**: 기존 4종에 Graphite, Nord, Dracula, Forest, Ember, Paper, Mist, Solarized Light를 추가했습니다. 환경설정의 모양 카테고리에서 색상을 미리 보고 선택할 수 있으며, 한국어, 영어, 일본어, 중국어(간체·번체) UI를 지원합니다. 언어는 설정 메뉴에서 바로 변경하거나 macOS 설정을 따를 수 있습니다.

## 소스 코드 패키지 구조

```text
src/
├── main.rs                    # 실행 진입점 (macOS Finder 핸들러 및 임베디드 아이콘)
├── lib.rs                     # 라이브러리 크레이트 루트
├── core/                      # GUI 독립적 핵심 파일 관리 엔진
│   ├── fs_entry.rs            # 디렉터리 탐색, 정렬, 권한, 디스크 용량, 볼륨 목록
│   ├── operations.rs          # 복사/이동/이름변경/폴더생성/휴지통삭제/폴더용량계산
│   ├── archive.rs             # ZIP/TAR/TAR.GZ 가상 탐색, 압축(Pack) 및 해제(Unpack)
│   ├── search.rs              # Find Files (와일드카드/정규식/내용/크기/수정일 검색)
│   ├── duplicates.rs          # 중복 파일 탐지 (용량 그룹화 + SHA-256)
│   ├── fs_meta.rs             # 파일 속성, rwx/8진수 권한, 소유자/그룹, 재귀 통계
│   ├── encode.rs              # UUE / MIME Base64 인코딩·디코딩
│   ├── ftp.rs                 # FTP(passive) 클라이언트, MLSD/LIST 파서, 업/다운로드
│   ├── ftps.rs                # TLS 기반 FTP 클라이언트
│   ├── sftp.rs                # OpenSSH 채널의 SFTP 전송 및 원격 파일 작업
│   ├── transfer.rs            # 백그라운드 복사/이동 큐와 워커 스레드
│   ├── multi_rename.rs        # Multi-Rename Tool 마스크/카운터/정규식/Undo
│   ├── diff.rs                # 파일 내용 Diff 비교 및 폴더 동기화(빈 폴더 포함) 엔진
│   └── tools.rs               # 파일 분할/합치기, CRC32/MD5/SHA256, 텍스트/Hex 프리뷰
├── storage/                   # 환경설정 및 탭/Hotlist 영구 저장
│   └── config.rs
├── platform/                  # macOS 네이티브 브리지
│   ├── macos_bridge.rs        # Rust FFI 브리지
│   └── macos_open.m           # Finder Apple Events, Services, Reveal, Trash, Locale
├── i18n/                      # 한국어 / English / 日本語 / 简体中文 / 繁體中文
│   ├── mod.rs                 # 언어 선택과 번역 조회
│   └── catalog.tsv            # 메뉴, 설정, 대화상자 번역
└── ui/                        # eframe + egui 프레젠테이션 계층
    ├── app.rs                 # 메인 앱, 메뉴/툴바/드라이브바/듀얼패널/명령줄/기능키바
    ├── pane.rs                # 패널/탭/선택/필터/가상 아카이브 상태 관리
    ├── viewer.rs              # F3 Lister & Quick View (Text/Hex/Image, 아카이브 엔트리 포함)
    ├── thumbnails.rs          # 썸네일 보기용 이미지 디코드/캐시
    ├── dialogs.rs             # 각종 도구 및 작업 대화상자 상태
    ├── preferences.rs         # 카테고리별 환경설정
    ├── about.rs               # 버전, Finder 연동, 주요 단축키 안내
    ├── startup.rs             # 탭·글꼴·볼륨 백그라운드 초기화
    ├── theme.rs               # 12종 내장 테마 팔레트
    └── fonts.rs               # macOS 고정폭 및 한·일·중 글꼴
```

## Docker로 빌드하기

기존 `scripts/build-docker.sh`가 Rust 바이너리를 빌드하고 `dist/VeloCommand.app`에 번들링합니다. Docker 데몬에 접속할 수 있으면 osxcross를 사용합니다. Docker를 사용할 수 없는 macOS에서는 Rust, Xcode Command Line Tools, Python 3과 Pillow로 네이티브 빌드를 실행합니다. 원하는 경우 `VELOCOMMAND_BUILD_BACKEND=docker` 또는 `VELOCOMMAND_BUILD_BACKEND=native`를 지정할 수 있습니다. Intel 네이티브 빌드에는 Rust의 `x86_64-apple-darwin` 타깃이 필요합니다.

```bash
# Apple Silicon (arm64) 빌드 및 VeloCommand.app 생성
make build
# 또는
./scripts/build-docker.sh aarch64-apple-darwin

# Intel Mac 빌드
make build-intel

# Apple Silicon 배포 이미지 (dist/VeloCommand-0.1.4-arm64.dmg)
make dmg

# Docker 안에서 단위 테스트 실행
make test
```

## GitHub Actions 빌드

`main` 브랜치나 `v*` 태그를 푸시하면 Apple Silicon과 Intel에서 테스트만 실행합니다. 풀 리퀘스트와 **Run workflow**를 통한 수동 실행은 앱과 DMG도 빌드합니다. 실행 결과의 **Artifacts**에서 아키텍처별 DMG와 SHA-256 파일을 내려받을 수 있습니다.

수동 실행에서 `version`에 `1.2.3`처럼 입력하면 해당 실행의 앱 버전과 DMG 파일명에 반영됩니다. 비워 두면 `Cargo.toml`에 있는 버전을 사용합니다. 기존 태그에서 게시할 때는 태그의 버전을 사용합니다.

## 소프트웨어 업데이트

VeloCommand는 실행 시 정식 릴리스를 확인합니다. 새 버전이 있으면 릴리스 노트와 함께 **지금 업데이트 및 재시작**, **나중에**, **이 버전 건너뛰기**를 표시합니다. **지금 업데이트 및 재시작**을 누르면 DMG를 내려받아 SHA-256 체크섬과 앱 서명을 검증한 뒤 새 버전을 설치하고 재시작합니다. **도움말 → 업데이트 확인…** 또는 **VeloCommand 정보**에서 다시 확인할 수 있습니다.

**환경설정 → 연결**에서 시작 시 업데이트 확인 여부와 업데이트에 사용할 프록시를 설정할 수 있습니다. 환경 변수 설정을 사용하거나, 프록시 없이 연결하거나, 인증 정보가 없는 HTTP, HTTPS 또는 SOCKS5 프록시 URL을 직접 입력하세요.

새 버전을 배포하려면 **Actions → macOS build → Run workflow**에서 `main`을 선택하고, `version`에 `1.1.0`처럼 입력한 뒤 `publish`를 체크하세요. CLI에서는 `gh workflow run macos-build.yml --ref main -f version=1.1.0 -f publish=true`를 실행하면 됩니다. 두 빌드가 통과하면 빌드한 커밋에 `v1.1.0` 태그를 만들거나 같은 커밋의 기존 태그를 재사용합니다. 두 DMG와 SHA-256 체크섬은 [GitHub Releases](https://github.com/sleekhan/velocommand/releases)에 게시됩니다.

## macOS Finder 연동 및 설치

DMG를 열면 Finder에 **VeloCommand Installer** 볼륨이 나타납니다. 왼쪽의 **VeloCommand.app**을 오른쪽 **Applications**로 끌어 놓으세요. 이전 이미지의 볼륨이 열려 있다면 새 볼륨과 구분하여 확인할 수 있습니다.

```bash
# /Applications에 설치하고 Finder Services 등록
make install
# 또는
./scripts/install-macos.sh
```

1. **다음으로 열기** — Finder에서 폴더 또는 지원하는 압축 파일을 선택한 뒤 **다음으로 열기 → VeloCommand**를 선택합니다.
2. **서비스** — Finder의 우클릭 메뉴에서 **서비스 → VeloCommand에서 열기**를 선택합니다.
3. **드래그 앤 드롭** — 파일이나 폴더를 VeloCommand 창에 끌어 놓으면 해당 위치로 이동합니다.
4. **터미널** — `open -a VeloCommand ~/Documents`로 폴더를 엽니다.

메인 창 위치와 크기는 macOS에서 저장되어 다음 실행 때 복원됩니다. 앱의 **도움말 → VeloCommand 정보**에서 버전, Finder 연동 방법, 주요 단축키를 확인할 수 있습니다.

## 시작 성능 기록

저장된 탭의 경로부터 복원하고 활성 탭의 목록, 글꼴, 볼륨은 백그라운드에서 불러옵니다. 비활성 탭은 선택할 때 목록을 읽습니다. 다음 명령으로 AppKit 초기화, 첫 UI 프레임 준비, 디렉터리·글꼴·볼륨 작업의 소요 시간을 터미널에서 볼 수 있습니다.

```bash
VELOCOMMAND_STARTUP_TRACE=1 ./dist/VeloCommand.app/Contents/MacOS/velocommand
```

## Total Commander 호환 범위

Windows용 WCX/WDX/WFX/WLX 바이너리 플러그인, 레거시 병렬 포트 및 전용 USB 전송 케이블, Packer 플러그인 전용 형식은 별도 이식이 필요합니다. Windows 탐색기 연동에 대응하는 기능은 Finder, Quick Look, 휴지통, Services, SMB 볼륨으로 제공됩니다. 아카이브 내용 검색은 ZIP 계열과 TAR 계열에 제공되며 현재 한 번에 폴더 하나를 검색합니다.

## 라이선스

VeloCommand는 [MIT 라이선스](LICENSE)로 배포됩니다.
