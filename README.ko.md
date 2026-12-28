<p align="center">
  <img src="src-tauri/icons/128x128@2x.png" width="112" alt="Baton 로고">
</p>

<h1 align="center">Baton</h1>

<p align="center">여러 코딩 에이전트를 한 작업 공간에서.</p>

<p align="center">
  <a href="https://github.com/Baton-IDE/Baton/releases/latest">다운로드</a> ·
  <a href="https://github.com/Baton-IDE/extensions">확장</a> ·
  <a href="CONTRIBUTING.md">기여하기</a> ·
  <a href="README.md">English</a>
</p>

Baton은 Claude Code, Codex, Antigravity, DeepSeek를 나란히 실행하고, 편집기와 Git, 터미널까지 한 창에서 쓰는 데스크톱 앱이에요. Rust와 [GPUI](https://www.gpui.rs)로 만든 네이티브 앱이고, 에이전트와는 [Agent Client Protocol](https://agentclientprotocol.com)로 통신해요.

> [!NOTE]
> Baton은 독립적인 오픈소스 프로젝트예요. Anthropic, OpenAI, Google, DeepSeek의 공식 제품이 아니고, 이 회사들과 제휴하거나 보증을 받은 것도 아니에요. 각 에이전트는 본인 계정으로, 제공사의 약관에 따라 사용해요.

## 기능

**에이전트**

- 대화마다 에이전트, 모델, 옵션을 따로 골라 여러 개를 동시에 실행해요.
- **에이전트 모드**: 리드 에이전트가 일을 나눠서 직접 고른 팀에 맡겨요. 파일을 고치는 작업은 각자의 Git 워크트리에서 하고, 결과는 Baton이 합쳐요.
- 지원하는 에이전트는 계정을 여러 개 쓸 수 있고, 사용 한도가 얼마나 남았는지 볼 수 있어요.
- MCP 서버를 한 번 등록하면 모든 에이전트가 같이 써요.

**작업 공간**

- 화면을 나눌 수 있는 코드 편집기. 언어 서버로 자동 완성, 정의로 이동, 이름 바꾸기, 문제 표시를 지원해요.
- 변경 비교, 커밋 그래프, 브랜치를 다루는 Git 패널
- 폴더 전체 검색과 바꾸기, 나와 에이전트가 고친 기록
- 터미널, 그리고 파일이나 직접 입력한 명령을 실행하는 버튼

**확장**

- 테마, 파일 아이콘, 언어, 언어 서버를 앱 안에서 설치해요.
- JavaScript로 확장을 직접 만들 수 있어요. 만드는 법은 [확장 가이드](native/crates/ext/GUIDE.ko.md)에 있어요. 확장은 격리된 곳에서 실행되고, 컴퓨터의 프로그램을 실행할 수 없고, 무언가에 접근하기 전에 먼저 물어봐요.
- 앱의 기본 언어는 영어예요. 한국어 같은 다른 언어는 언어 팩으로 설치해요.

## 설치

[최신 릴리스](https://github.com/Baton-IDE/Baton/releases/latest)에서 맞는 파일을 받아요.

| 시스템 | 파일 |
| --- | --- |
| macOS 11 이상 (Apple Silicon) | `Baton_<버전>_aarch64.dmg` |
| Windows (x64) | `Baton_<버전>_x64-setup.exe` |
| Linux (x64) | `Baton_<버전>_amd64.AppImage` |
| Debian, Ubuntu (x64) | `Baton_<버전>_amd64.deb` |
| Arch, CachyOS (x64) | `PKGBUILD`를 받아 `makepkg -si` |

새 버전이 나오면 앱이 알려 주고 바로 설치할 수 있어요. `.deb`와 Arch 패키지는 알림만 해요.

아직 Apple이나 Microsoft 인증서로 서명하지 않아서 처음 열 때 경고가 나올 수 있어요.

- **macOS**: 창을 닫고 **시스템 설정 → 개인정보 보호 및 보안**에서 **그래도 열기**를 눌러요.
- **Windows**: **추가 정보 → 실행**을 눌러요.

### 에이전트에 필요한 것

| 에이전트 | 필요한 것 |
| --- | --- |
| Claude Code, Codex | [Node.js](https://nodejs.org) (ACP 어댑터를 `npx`로 실행해요) |
| Antigravity | Antigravity CLI (`agy`) |
| DeepSeek | npm으로 설치하는 `dsh` CLI |

그다음 폴더를 열고 에이전트를 고른 뒤, 안내가 나오면 로그인해요.

## 한국어로 쓰기

시스템 언어가 한국어면 처음 켰을 때 언어 팩을 설치할지 물어보는 카드가 나와요. 카드를 닫았다면 확장 탭에서 한국어를 찾아 설치해요.

## 직접 빌드하기

Rust 1.100.1 이상이 필요해요. Linux에서는 [CONTRIBUTING.md](CONTRIBUTING.md#set-up)에 적힌 패키지도 설치해요.

```sh
git clone https://github.com/Baton-IDE/Baton.git
cd Baton/native
cargo run --release
```

이렇게 하면 **Baton Preview**가 빌드돼요. 설정과 대화는 배포된 앱과 같은 곳에 저장해요. 건드리지 않고 시험하려면 `BATON_NATIVE_HOME`을 빈 폴더로 지정해요.

## 기여하기

버그 제보, 아이디어, Pull Request 모두 환영해요. [CONTRIBUTING.md](CONTRIBUTING.md)부터 읽어 주세요. 테마, 언어, 번역은 [Baton-IDE/extensions](https://github.com/Baton-IDE/extensions)에 있어요.

## 라이선스

[Apache License 2.0](LICENSE). Baton이 쓰는 라이브러리와 글꼴의 라이선스는 앱의 **설정 → 정보**에서 볼 수 있어요.

제품 이름과 상표는 각 소유자의 것이에요.
