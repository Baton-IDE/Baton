# 코드 확장 설계 (제안)

상태: **만드는 중(웹 요청, 비밀번호, 소켓, 로컬 웹 서버, 앱 연결, 계속 동작하기까지 5단계와 언어 팩 끝, 다음은 6단계).** 외부에 공개하기 전까지 형식이 바뀔 수 있어요.
지금 동작하는 확장(테마, 아이콘, 언어 서버)은 [README.md](README.md)에 있어요.

## 목표
VS Code처럼 **누구나 확장을 만들 수 있는 환경**을 여는 일이에요. Baton이 특정 기능(DB, Discord 등)을 직접 만드는 게
아니라, 그런 기능을 만들 수 있는 **일반 도구**를 제공해요.

- 확장을 설치하면 사이드바에 탭이 생기고, 본문에 탭을 열고, 명령 팔레트에 명령을 더할 수 있어요.
- 확장은 **데이터만 보내고, 그리는 일은 Baton이 해요.** 그래서 모든 확장이 같은 모양과 테마를 따르고,
  내부 Rust 부품(`side_ui.rs`)이 바뀌어도 확장이 깨지지 않아요.
- 허용하지 않은 일은 **실제로 못 해요.** 안내 문구로만 막지 않아요.
- 도구가 충분한지는 네 가지로 확인해요: 로컬 웹 서버, API 요청 시험, DB 연결과 쿼리, Discord 활동 표시.

하지 않는 것: VS Code 확장 호환, 확장이 직접 그리는 화면(HTML, 캔버스), 앱 시작을 늦추는 확장,
**컴퓨터의 프로그램 실행(사용자 결정, 2026-12-27).**

## 실행 방식
확장 코드는 JavaScript 파일 하나(`main.js`)이고, 앱 안에 넣은 QuickJS 엔진(`rquickjs`)이 실행해요.
엔진은 앱과 분리된 도우미 프로세스에서 돌아요(같은 실행 파일을 다른 인자로 실행).

| 방식 | 권한을 실제로 막음 | 만들기 쉬움 | 부담 |
| --- | --- | --- | --- |
| **QuickJS (선택)** | 예. 파일, 네트워크, 프로세스 기능이 아예 없고 Baton의 API만 있음 | JS/TS, 번들 하나 | 약 1.4 MB |
| Node.js 등 일반 프로세스 | **아니요.** 사용자 권한으로 무엇이든 함 | 가장 쉬움(npm 전체) | 사용자가 Node 설치 |
| WASM (wasmtime) | 예 | 언어별 도구가 필요 | 엔진이 크고 배포가 잦음 |

시험 결과(rquickjs 0.15.0, macOS arm64): 엔진 시작 1 ms 미만, 행 5,000개를 만들어 JSON으로 바꾸는 데 15 ms,
무한 반복과 메모리 초과를 강제로 멈출 수 있음. Windows와 Linux 빌드는 첫 단계에서 확인해요.

제약: Node 전용 npm 패키지(`fs`, `child_process`를 쓰는 것)는 못 써요. 순수 JS 패키지는 번들에 넣어 쓸 수 있어요.

도우미 프로세스를 따로 두는 이유는 엔진에 문제가 생겨도 앱과 대화가 죽지 않게 하기 위해서예요.
확장마다 엔진을 따로 만들어 서로의 데이터를 볼 수 없어요.

엔진은 나중에 바꿀 수 있어요. 앱은 정해진 메시지(`native/crates/ext/src/protocol.rs`)만 주고받고 엔진을 몰라요. 그래서 확장에는
`baton.*`과 표준 JS만 약속하고, QuickJS만의 기능은 드러내거나 문서에 적지 않아요.

## 확장의 모양
```json
{
  "id": "todo-list",
  "name": "TODO 모아보기",
  "version": "1.0.0",
  "publisher": "someone",
  "baton": "0.4.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js", "permissions": { "files.read": ["**/*.rs", "**/*.ts"] } },
    "views": [{ "id": "todos", "title": "TODO", "icon": "list-checks", "place": "side" }],
    "commands": [{ "id": "refresh", "title": "TODO 새로고침" }]
  }
}
```
확장은 화면이 처음 보이거나 명령을 실행할 때 켜져요. 앱을 켤 때는 켜지지 않아요. 화면 없이 계속 도는 확장은
`background` 권한을 적고, 이때도 앱이 다 뜬 뒤에 켜져요.

```js
baton.views.provide("todos", async () => {
  const hits = await baton.files.search({ query: "TODO", glob: "**/*.rs" });
  return {
    toolbar: [{ icon: "refresh-cw", label: "새로고침", command: "refresh" }],
    body: { type: "list", rows: hits.map((hit) => ({
      id: `${hit.path}:${hit.line}`,
      file: hit.path,
      title: hit.text.trim(),
      detail: String(hit.line),
      open: { path: hit.path, line: hit.line },
    })) },
  };
});
baton.commands.on("refresh", () => baton.views.refresh("todos"));
```

## 화면 형식 (api 1)
화면 하나는 `{ toolbar?, search?, banner?, body }`예요. `views[].place`가 `side`면 왼쪽 탭, `tab`이면 파일처럼
본문에 열리는 탭이에요. 1단계에는 `toolbar`와 `list`(접는 행 포함), 안내 문구만 있어요. `tab`은 여러 개 열 수 있고(요청마다, DB마다 하나) 화면 나누기도 돼요.

| `body.type` | 내용 | 그리는 부품 |
| --- | --- | --- |
| `list` | `rows`, 또는 접을 수 있는 `sections: [{ id, title, count?, rows }]` | 행, 섹션 제목, 개수 표시 |
| `tree` | `children`이 있는 행. `lazy: true`면 펼칠 때 물어봄 | 행, 펼침 표시 |
| `form` | 한 줄/여러 줄 입력, 선택, 체크, 버튼 | 입력 상자 |
| `table` | 열과 행. 정렬, 열 너비, 셀 복사, 쪽 넘김(`more`) | 새로 만들어요 |
| `code` | 문법 색이 있는 글. 읽기 전용이거나 입력용(SQL, JSON) | 편집기 |
| `split` | 위아래나 좌우로 나눈 두 화면(쿼리 위, 결과 아래) | 나누기 막대 |
| `markdown` | 글. 링크는 시스템 브라우저로, 외부 이미지는 불러오지 않음 | 대화와 같은 마크다운 |
| `empty`, `loading`, `error` | 문구와 버튼 하나 | 안내 문구 |

행: `id`, `title`, `subtitle?`, `detail?`(오른쪽), `icon?` 또는 `file?`(파일 아이콘과 이름), `tone?`, `badge?`,
`tooltip?`, `selected?`, `actions?`(마우스를 올리면 나오는 버튼, 최대 3개), `menu?`(오른쪽 클릭), `open?` 또는 `command?`(클릭).

- 색은 뜻으로만 정해요: `tone`은 `normal | muted | accent | ok | warn | danger`. 색 값, 크기, 글꼴은 정할 수 없어요.
- 아이콘은 Baton에 있는 이름만 써요.
- 모르는 필드는 무시하고, 모르는 `type`은 "이 버전에서는 볼 수 없어요"로 보여줘요.
- 한도: 화면 데이터 2 MB, 행 20,000개, 글자 1,000자(넘으면 자름), 화면 갱신 초당 10번.

그 밖의 표시: 명령 팔레트의 명령, 알림(`baton.ui.toast`), 확인 창(`baton.ui.confirm`, 확장 이름이 항상 보임).
편집기 줄 표시와 대화 안의 카드는 api 2에서 다뤄요.

### 4단계의 형식 (api 1)
정확한 모양은 `native/crates/ext/src/page.rs`예요. 화면은 `{ title?, toolbar?, banner?, version?, body }`이고, `banner`는 위쪽에 나오는 알림
`{ text, tone?, button? }`이에요.

| `body.type` | 내용 |
| --- | --- |
| `form` | `fields`, `buttons?`(6개까지, `primary`가 주 버튼), `submit?`(한 줄 입력에서 Enter, 어디서나 ⌘/Ctrl+Enter) |
| `code` | `text`, `language?`, `wrap?`. `id`가 있으면 고칠 수 있고 `placeholder?`, `submit?`(⌘/Ctrl+Enter)도 돼요 |
| `table` | `columns: [{ title, width?, align? }]`, `rows: [{ id?, cells, tone?, menu?, open?, command? }]`, `more?`(버튼), `empty?`(문구) |
| `markdown` | `text`. 링크는 시스템 브라우저로, 이미지는 불러오지 않음 |
| `split` | `first`, `second`, `direction?`(`down`, `right`), `size?`(0.1~0.9). 세 겹까지 |
| `loading` | `text?` |

입력(`fields[].type`): `text`(`multiline`, `password`), `select`(`options`, `change`), `check`(`change`), `note`(글), `row`(옆으로 나란히, `small`은 좁게).

- 명령은 두 번째 인자로 그 화면의 **지금 값**을 받아요: `on("send", (args, { values }) => …)`. `values`의 이름은 입력과 `code`의 `id`예요.
  그래서 입력할 때마다 확장에 알리지 않아요.
- 화면을 다시 보내도 사용자가 입력한 값은 그대로예요. 보낸 `value`가 전과 달라진 입력만 바뀌고, `version`을 바꾸면 모두 보낸 값으로 돌아가요.
  잠깐 `loading`을 보여줬다가 같은 입력을 다시 보내도 적은 값이 돌아와요.
- 값은 메모리에만 두고 저장하거나 기록하지 않아요.
- 표의 정렬, 열 너비, 셀과 행 복사는 Baton이 해요. 정렬은 받은 행만 해요.
- 목록의 `search`, `badge`, `selected`, 펼칠 때 묻는 `lazy`는 아직 없어요.

## 권한
설치 전에 확장이 요청한 권한을 우리말로 모두 보여주고 한 번에 허락받아요. 업데이트로 권한이 **늘어나면** 다시
물어보고, 그전까지는 옛 버전이 계속 동작해요. 확장 페이지에서 언제든 끌 수 있어요.

| 권한 | 할 수 있는 일 | 설치 화면 문구 | 위험 |
| --- | --- | --- | --- |
| (없음) | 자기 화면, 명령, 알림, 자기 저장 공간(폴더별 5 MB), 사용자가 누른 파일 열기 | 표시 안 함 | 낮음 |
| `files.read` | 적은 경로의 파일 읽기, 찾기, 바뀜 알림 | "이 폴더의 파일을 읽어요: …" | 보통 |
| `files.write` | 적은 경로의 파일 만들기, 고치기, 휴지통으로 보내기 | "이 폴더의 파일을 바꿔요: …" | 높음 |
| `git.read` | 상태, 커밋 목록, 변경 내용 | "Git 기록을 읽어요" | 보통 |
| `history.read` | 히스토리 탭의 수정 기록 | "파일 수정 기록을 읽어요" | 보통 |
| `http` | 적은 주소에 요청(`["https://api.github.com"]`). `"ask"`면 사용자가 정한 주소로 보내고 **새 주소마다 Baton이 물어봄** | "다음 사이트와 통신해요: …" 또는 "입력한 주소로 요청을 보내요" | 높음 |
| `socket` | TCP/TLS 연결. 주소마다 Baton이 물어봄. DB처럼 HTTP가 아닌 통신을 확장이 직접 구현 | "허락한 서버에 직접 연결해요" | 높음 |
| `server` | 이 컴퓨터에서만 열리는 서버(`127.0.0.1`). 요청은 확장이 답하거나 폴더의 파일을 보여줌 | "이 컴퓨터에서만 열리는 웹 서버를 켜요" | 보통 |
| `ipc` | Baton이 허용한 로컬 앱 연결만(처음에는 `discord`) | "이 컴퓨터에 켜진 앱과 연결해요: Discord" | 보통 |
| `secrets` | 비밀번호를 운영체제의 키 저장소에 보관 | "비밀번호를 보관해요" | 보통 |
| `editor.active` | 지금 연 파일의 이름과 언어, 폴더 이름(내용은 아님) | "지금 연 파일 이름을 알아요" | 보통 |
| `background` | 화면이 없어도 계속 동작 | "Baton이 켜져 있는 동안 계속 동작해요" | 보통 |
| `chat.insert` | 입력창에 글 넣기. 보내기는 사용자만 | "대화 입력창에 글을 넣어요" | 보통 |

### 3단계의 형식 (api 1)
요청은 `contributes.code.permissions`에 적어요: `files.read`와 `files.write`는 경로 패턴 목록(`"**"`는 전체), `git.read`,
`history.read`, `editor.active`는 `true`. 허락한 것은 설치 상태(`state.json`의 `granted`)에 저장하고, **적은 것과 허락한 것이 겹치는
만큼만** 쓸 수 있어요(`baton_ext::permissions`). 그래서 업데이트로 늘어난 권한은 허락하기 전까지 꺼져 있고 나머지는 그대로 동작해요.
허락하지 않은 요청은 오류로 끝나요. 허락이 바뀌면 확장을 다시 시작해요.

| 함수 | 권한 | 결과 |
| --- | --- | --- |
| `files.read(path)` | `files.read` | 글(UTF-8, 1 MB까지) |
| `files.list({ glob?, limit? })` | `files.read` | 경로 목록. `.gitignore`를 따름 |
| `files.search({ query, regex?, matchCase?, wholeWord?, glob?, limit? })` | `files.read` | `[{ path, line, text }]` |
| `files.stat(path)` | `files.read` | `{ size, modified }`, 없으면 `null` |
| `files.onChange(fn)` | `files.read` | 폴더의 파일이 바뀌면 부름(무엇인지는 안 알려줌) |
| `files.write(path, text)` | `files.write` | 만들거나 바꿈. 없는 폴더도 만듦 |
| `files.rename(from, to)`, `files.trash(path)` | `files.write` | 파일 하나. 있는 파일은 덮어쓰지 않음 |
| `git.status()` | `git.read` | `{ branch, ahead, behind, files: [{ path, status, staged }] }`, 저장소가 아니면 `null` |
| `git.log({ skip?, limit? })` | `git.read` | `[{ hash, parents, subject, author, time, refs }]` |
| `git.commitFiles(hash)` | `git.read` | `[{ path, status }]` |
| `git.diff(path, { staged?, commit? })` | `git.read` | `{ before, after }` |
| `history.list({ limit? })` | `history.read` | `[{ path, time, kind, added, removed }]`. 누가 했는지는 안 알려줌 |
| `editor.active()` | `editor.active` | `{ path, language }`, 없으면 `null` |
| `editor.onChange(fn)` | `editor.active` | 앞에 보이는 파일이 바뀌면 부름 |

항상 지키는 것
- 열린 폴더 밖은 못 봐요. `..`과 밖으로 나가는 링크는 거절해요(`files.rs`의 검사를 그대로 씀).
- `.env*`, 개인 키, `.git/`, `.baton/`은 `files.read`가 있어도 읽지 못해요.
- 그 파일들은 바꾸지도 못하고, 저장하면 프로그램이 실행될 수 있는 도구 설정(`.claude/`, `.codex/`, `.gemini/`, `.cursor/`, `.vscode/`,
  `.idea/`, `.zed/`, `.husky/`, `.githooks/`, `.mcp.json`, `.envrc`)과 에이전트에게 주는 지침(`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`)도
  바꾸지 못해요. 목록은 `crates/bridge/src/ext_access.rs`의 `PROTECTED*`예요.
- 파일, Git, 기록 요청은 확장마다 한 번에 8개까지 처리해요. 더 부르면 도우미가 줄을 세워요.
- `files.read`를 `http`, `socket`, `ipc`와 함께 요청하면 "파일 내용을 밖으로 보낼 수 있어요"라고 따로 알려요.
  `server`는 이 컴퓨터에서만 접속할 수 있어서 넣지 않아요.
- 비밀번호는 Baton의 입력창으로 받아요. 저장한 확장만 쓸 수 있고 기록에 남기지 않아요. HTTP 요청에는 이름만 적어
  값을 보지 않고 쓸 수 있어요. 소켓으로 직접 로그인하는 확장은 값을 읽어야 하므로 설치할 때 그렇게 알려요.
- `ipc`에 아무 소켓이나 허용하지 않아요. Docker 소켓처럼 프로그램 실행으로 이어지는 것이 있기 때문이에요.
- `http`와 `socket`은 이름이 가리키는 실제 주소를 확인하고 그 주소로만 연결해요. 리디렉션도 다시 확인하고,
  Baton 자신의 포트에는 연결하지 못해요.
- `files.write`로 고친 스크립트를 사용자가 나중에 실행할 수는 있어요. 그래서 위험을 높음으로 표시하고 히스토리 탭에 남겨요.
- 열린 폴더(받아온 저장소)는 확장을 설치하거나 권한을 줄 수 없어요.
- 권한이 있어도 **절대 못 하는 것**: 컴퓨터의 프로그램 실행, 계정과 토큰, 대화 내용 읽기, 에이전트에게 메시지 보내기, 권한 요청 대신 승인하기,
  터미널에 입력하기, 다른 확장의 데이터 보기.

### 5단계의 형식 (api 1): 웹 요청과 비밀번호
**권한.** `http`는 요청을 보낼 주소의 목록이에요. 주소는 `https://api.github.com`, `https://*.example.com`(아래 이름 모두), `http://localhost:*`(모든 포트)
처럼 적고 경로는 적지 않아요(`baton_ext::origin`). `"ask"`를 넣으면 목록에 없는 주소로도 보낼 수 있고, 새 주소마다 Baton이 물어봐요(이번만, 항상 허락, 거절).
"항상 허락"한 주소는 `state.json`의 `origins`에 저장하고 확장 페이지에서 지울 수 있어요. `secrets`는 비밀번호 보관, `secrets.read`는 그 값을 읽기예요.

| 함수 | 권한 | 결과 |
| --- | --- | --- |
| `fetch(url, { method?, headers?, body?, signal?, redirect?, timeout? })` | `http` | 웹 표준의 `Response`. `timeout`(ms, 기본 30초, 최대 120초)만 Baton이 더한 것 |
| `secrets.ask({ name, title?, origin? })` | `secrets` | 사용자가 Baton의 창에 입력. 저장하면 `true`, 취소하면 `false`. **값은 확장에 주지 않음** |
| `secrets.set(name, value, { origin? })` | `secrets` | 확장이 이미 아는 값(받아 온 토큰 등)을 보관 |
| `secrets.has(name)`, `secrets.delete(name)`, `secrets.keys()` | `secrets` | 있는지, 지우기, 이름 목록 |
| `secrets.get(name)` | `secrets.read` | 값, 없으면 `null` |

- 요청 헤더에 `{{secret:이름}}`이라고 적으면 Baton이 보낼 때 값으로 바꿔요: `headers: { Authorization: "Bearer {{secret:token}}" }`.
  `origin`을 정해 보관한 것만, 그 주소로 보낼 때만 바꿔요. 다른 주소면 요청이 오류로 끝나요.
- 표준 이름도 있어요: `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal`, `URL`, `URLSearchParams`, `TextEncoder`, `TextDecoder`, `atob`, `btoa`.
  스트리밍, `FormData`, `Blob`, 쿠키 보관은 아직 없어요.
- 보내는 내용과 받는 내용은 5 MB까지, 한 번에 6개까지 보내고 나머지는 도우미가 줄을 세워요.
- 이름이 가리키는 실제 주소를 확인하고 그 주소로만 연결해요. 인터넷 주소로 허락한 이름이 이 컴퓨터나 내부망을 가리키면 거절해요. 리디렉션은 한 번마다
  처음부터 다시 확인하고, 다른 주소로 넘어가면 `Authorization`, `Cookie`와 비밀번호가 든 헤더를 빼요. Baton 자신의 포트에는 연결하지 못해요.
- 비밀번호는 `<data>/extension-storage/<확장>/secrets.json`에 암호로 바꿔 저장하고, 그 열쇠 하나를 운영체제의 키 저장소에 둬요. 키 저장소를 못 쓰면 저장하지 않아요.
  확장을 지우거나 다른 곳에서 받은 같은 이름의 확장으로 바꾸면 쓸 수 없어요.

### 소켓 (api 1)
**권한.** `socket`은 연결할 서버의 목록이에요. `db.example.com:5432`, `*.example.com:5432`, `localhost:*`처럼 **이름과 포트**를 적고, `"ask"`는 `http`와 같아요.
허락한 주소는 `origins`에 `tcp://이름:포트`로 저장해요(`origin::address_of`). `http`의 허락과 `socket`의 허락은 서로 통하지 않아요.

```js
const socket = await baton.socket.connect({ host: "localhost", port: 5432, tls: false, timeout: 10_000, signal });
await socket.write(bytes);            // Uint8Array, ArrayBuffer, 글(UTF-8)
const chunk = await socket.read();    // Uint8Array, 상대가 끝내면 null
for await (const chunk of socket) {}  // 끝날 때까지
await socket.startTls({ servername: "db.example.com" });  // 평문으로 시작해 암호화로 바꾸는 규약(PostgreSQL, MySQL, SMTP)
await socket.end();                   // 더 보내지 않음
socket.close();                       // 닫기. 기다리던 read와 write는 오류로 끝남
```

- 확장이 `read`로 **가져갈 때만** 받아요. 그래서 확장이 느려도 데이터가 쌓이지 않아요. 한 소켓에서 `read`는 한 번에 하나이고, `write`는 부른 순서대로 보내요.
- `tls`는 `true`이거나 `{ servername?, verify?, ca? }`예요. 인증서는 운영체제의 기준으로 확인해요. `ca`(PEM)를 주면 그 인증 기관만 믿고, `verify: false`면 확인하지 않아요(가이드에서 말려요).
- 주소 확인은 `http`와 같아요: 실제 주소를 확인하고 그 주소로만 연결하고, 인터넷 이름이 내부망을 가리키면 거절하고, Baton 자신의 포트는 막아요. 프록시는 쓰지 않아요.
- 확장마다 소켓 16개까지, `read` 한 번에 64 KB까지예요. `write`는 도우미가 1 MB씩 나눠 보내요(요청 하나는 5 MB까지). 확장이 멈추면 모두 닫혀요. 서버처럼 연결을 받는 일은 못 해요.
- 비밀번호로 로그인하는 규약은 값을 계산해야 해서 `secrets.read`가 필요해요.

### 로컬 웹 서버 (api 1)
**권한.** `server: true`. 폴더의 파일을 보여주려면 `files.read`도 필요하고, 그 권한으로 읽을 수 있는 파일만 나가요.

```js
const server = await baton.server.start({
  port: 3000,                                    // 1024~65535. 없으면 비어 있는 포트
  files: { dir: "dist", fallback: "index.html" }, // "dist"라고만 적어도 됨. 폴더 전체는 ""
  fetch: async (request) => new Response("안녕하세요"), // 표준 Request를 받아 Response를 돌려줌. null이면 "내 것이 아님"
});
server.url;      // "http://127.0.0.1:3000"
server.port; server.closed;
await server.close();
await baton.ui.openUrl(server.url); // 기본 브라우저로 열기
```

- `files`와 `fetch` 중 하나는 있어야 해요. `GET`과 `HEAD`는 파일을 먼저 찾고(폴더면 `index.html`), 없으면 `fetch`, 그것도 `null`이거나 없으면
  `fallback`(`Accept`에 `text/html`이 있는 `GET`, `HEAD`만), 끝으로 404예요. 파일은 Baton이 바로 보내므로 크기 제한이 없고 확장이 바쁘지 않아요.
- 볼 수 없는 파일(권한 밖, `.env*` 등)은 없는 파일과 똑같이 404예요. 폴더의 목록은 보여주지 않아요. 파일은 **서버를 연 때의 폴더**에서 찾아요. 다른 폴더를 열어도 서버는 그대로예요.
- `127.0.0.1`에서만 열려요. `Host`가 `127.0.0.1:포트`나 `localhost:포트`가 아니면 거절해요(DNS 리바인딩).
- 다른 사이트의 요청은 거절해요. `Origin`이 있으면 `http(s)://localhost`나 `127.0.0.1`(포트 무관)이어야 하고, `Origin`이 없는데 `Sec-Fetch-Site: cross-site`면
  새 화면으로 여는 `GET`(`Sec-Fetch-Mode: navigate`, `Sec-Fetch-Dest: document`)만 받아요. 그래서 로그인 뒤 돌아오는 주소(OAuth)로는 쓸 수 있어요. 두 헤더가 다 없는 요청(`curl` 등)은 받아요.
- 확장마다 서버 4개, 한 번에 답하는 `fetch` 32개(넘으면 기다림), 본문은 받는 것과 답하는 것 모두 5 MB, 답의 헤더는 64 KB, `fetch`의 답은 30초까지예요(넘으면 504). 웹소켓과 스트리밍은 아직 없어요.
- 확장이 멈추면 모두 닫혀요. 열린 서버는 확장 페이지에 보여요.
- 브라우저는 쿠키를 포트별로 나누지 않아서, `fetch`에 이 컴퓨터의 다른 개발 서버가 둔 쿠키가 보일 수 있어요. 구별할 방법이 없어 그대로 넘기고 가이드에 적어요.
- `ui.openUrl(url)`은 권한이 필요 없어요. 자기가 연 서버는 바로 열고, 다른 `http(s)` 주소는 Baton이 주소를 보여주며 매번 물어봐요(주소에 내용을 실어 보낼 수 있어서). 열면 `true`, 취소하면 `false`.

### 이 컴퓨터의 앱과 연결하기 (api 1)
**권한.** `ipc`는 연결할 앱의 목록이고, Baton이 아는 이름만 돼요(`baton_ext::permissions::IPC_APPS`, 지금은 `"discord"`). 경로는 적을 수 없고 `"ask"`도 없어요.

```js
const app = await baton.ipc.connect("discord", { timeout: 5_000, signal });
await app.write(bytes); const chunk = await app.read(); await app.end(); app.close(); // 소켓과 같음. startTls만 없음
```

- 어디에 연결할지는 Baton이 정해요. Discord는 Windows면 `\\.\pipe\discord-ipc-0`~`9`, 그 밖에는 `$XDG_RUNTIME_DIR`, `$TMPDIR`, `$TMP`, `$TEMP`, `/tmp`와 그 아래의
  Flatpak, Snap 폴더(`app/com.discordapp.Discord`, `snap.discord`)의 `discord-ipc-0`~`9` 가운데 처음 연결되는 것이에요.
- 소켓 파일의 주인과 받는 프로그램의 사용자가 나(또는 root)일 때만 연결해요. 여럿이 쓰는 컴퓨터의 `/tmp`에 다른 사람이 가짜를 둘 수 있기 때문이에요.
  Windows에서는 파이프의 주인을 아직 확인하지 않아요(이름을 먼저 차지한 다른 사용자와 연결될 수 있음).
- 앱이 꺼져 있으면 `Discord가 켜져 있지 않아요.` 오류예요. 앱이 다시 켜졌을 때 연결하는 것은 확장이 해요(가이드에 예제).
- 주고받는 내용은 Baton이 보지 않아요. Discord는 로그인이 필요한 일을 자기 창에서 사용자에게 따로 물어봐요.
- 소켓과 번호, 한도(16개, 합쳐서)를 함께 써요. 확장이 멈추면 닫혀요.

### 계속 동작하기 (api 1)
**권한.** `background: true`. 새 함수는 없고, 언제 켜지는지만 달라요(`native/src/ext_host.rs`).

- Baton을 켜고 창이 뜬 뒤 3초쯤에 켜져요. 앱이 뜨는 속도를 늦추지 않으려는 것이에요. 그 뒤에 설치하거나 사용으로 바꾸거나 이 권한을 켜면 바로 켜져요. 업데이트해도 다시 켜져요.
- 폴더가 열려 있지 않아도 켜져요. 창 없이 확장만 돌지는 않아요. Baton을 닫으면 멈춰요.
- 오류나 한도로 멈추면 5초 뒤에 다시 켜요. 5분 안에 세 번 멈추면 그만두고, 사용자가 "다시 시작"을 누르거나 확장이 바뀌어야 켜져요. `main.js`를 읽지 못하는 것처럼 시작조차 못 하면 다시 해 보지 않아요.
- 이 권한을 끄면 화면이 보이지 않는 확장은 멈춰요. 보이면 새 권한으로 다시 시작해요.
- 알림, 대화 상자, 요청의 한도는 다른 확장과 같아요.

**도우미와 주고받는 요청** (`ToApp::Request`)

| 요청 | 내용 | 답 |
| --- | --- | --- |
| `http.fetch` | `{ id, url, method, headers: [[이름, 값]], body: null \| { text } \| { base64 }, redirect: "follow" \| "error" \| "manual", timeout }`. `id`는 취소할 때 쓰는 번호 | `{ url, status, statusText, headers: [[이름, 값]], redirected, body: { text } \| { base64 } }`. UTF-8이면 `text` |
| `http.abort` | `{ id }` | `null`. 그 요청은 오류로 끝남 |
| `secrets.ask` | `{ name, title, origin }`(없으면 `null`) | `true`, `false` |
| `secrets.set` | `{ name, value, origin }` | `null` |
| `secrets.has`, `secrets.delete`, `secrets.get` | `{ name }` | `true`/`false`, `null`, 값이나 `null` |
| `secrets.keys` | `{}` | 이름 목록 |
| `socket.connect` | `{ id, host, port, tls: null \| { servername, verify, ca }, timeout }`. `id`는 도우미가 정하는 소켓 번호(실행 중 다시 쓰지 않음), `servername`과 `ca`는 없으면 `null` | `null` |
| `socket.read` | `{ id }` | `{ base64 }`, 끝나면 `null` |
| `socket.write` | `{ id, base64 }` | 모두 보내면 `null` |
| `socket.startTls` | `{ id, servername, verify, ca }` | `null` |
| `socket.end` | `{ id }` | `null` |
| `socket.close` | `{ id }`. 연결 중인 것도 취소 | `null`. 모르는 번호여도 됨 |
| `ipc.connect` | `{ id, app, timeout }`. `id`는 소켓 번호와 같은 줄에서 정함. 그 뒤로는 `socket.read`, `socket.write`, `socket.end`, `socket.close`를 그대로 씀(`ipc` 권한만 있어도 됨). `socket.startTls`는 오류 | `null` |
| `server.start` | `{ id, port, files: null \| { dir, fallback }, fetch }`. `id`는 도우미가 정하는 서버 번호(실행 중 다시 쓰지 않음), `port`와 `fallback`은 없으면 `null`, `fetch`는 함수가 있는지(`true`/`false`) | `{ port }` |
| `server.respond` | `{ request, response: null \| { status, statusText, headers: [[이름, 값]], body: null \| { text } \| { base64 } } }`. `null`은 "내 것이 아님". 함수가 오류를 던지면 `{ request, error: true }` → 500 | `null`. 이미 끝난 요청이어도 됨 |
| `server.close` | `{ id }` | `null`. 모르는 번호여도 됨 |
| `ui.openUrl` | `{ url }`. 창이 처리 | `true`, `false` |

서버에 온 요청은 `ToHost::Event`로 알려요: 이름 `server.request`, 내용 `{ server, request, method, url, headers: [[이름, 값]], body: null | { text } | { base64 } }`.
`server`는 서버 번호, `request`는 Baton이 정하는 번호(실행 중 다시 쓰지 않음), `url`은 전체 주소예요. 도우미는 하나마다 `server.respond`를 한 번 보내요.

알아 둘 점: 시스템 프록시를 쓰면 이름을 프록시가 다시 찾아서 "확인한 주소로만 연결"을 보장하지 못해요. 모든 이름에 `198.18.x.x` 같은 가짜 주소를 주는
VPN에서는 인터넷 주소도 내부망으로 보여서, 목록에 적은 주소가 거절돼요.

Baton이 창에 직접 묻는 것(주소 허락, 비밀번호 입력, 열쇠)은 `ExtEvent::Ask`(`crates/bridge/src/ext_ask.rs`)예요.

## 언어 팩
Baton의 글자는 코드에 영어로 있고, 다른 언어는 **글자만 든 확장**이에요. 코드가 없어서 권한도 묻지 않아요.

```json
{
  "id": "lang-ko",
  "name": "한국어",
  "version": "1.0.0",
  "contributes": {
    "translations": [{
      "language": "ko", "name": "한국어", "path": "ko.json",
      "offer": "Baton을 한국어로 쓸 수 있어요.", "accept": "설치하고 다시 시작", "dismiss": "괜찮아요"
    }]
  }
}
```

- `language`는 `ko`, `pt-BR`, `zh-Hant` 같은 BCP 47 표기예요. `path`의 파일은 `{ "language": "ko", "texts": { "영어": "번역" } }`이고, 만드는
  방법은 [native/locales/README.md](../native/locales/README.md)에 있어요. 파일 하나는 1 MB까지예요.
- `name`, `offer`, `accept`, `dismiss`는 그 언어로 쓰고 200자까지예요. 뒤의 셋은 없어도 되지만, 하나라도 없으면 먼저 권하지 않아요.
- 레지스트리의 항목에는 `path`만 뺀 같은 내용이 있어요(`"kinds": ["translations"], "translations": [...]`). 설치하기 전에 그 언어로
  권할 수 있어야 해서예요. 틀린 값은 그 언어만 빠지고, 목록 전체는 그대로 읽어요.
- 고른 언어는 `prefs.json`의 `language`예요. 없으면 아직 고르지 않은 것(영어), `"en"`은 영어, `"<확장 id>/<언어>"`는 그 팩이에요.
- **언어는 시작할 때만 정해요.** 설정 → 화면에서 고르거나 팩을 직접 설치하면 다시 시작할지 물어봐요. 업데이트는 묻지 않고 다음 시작부터
  써요. 고른 팩을 지우거나 끄면 다음 시작부터 영어이고, 선택은 남아 있어서 다시 설치하면 돌아와요.
- 팩이 없거나 깨졌으면 영어로 시작해요. 팩에 없는 글자도 영어로 보여요.
- 고른 적이 없고 시스템 언어가 영어가 아니면, 레지스트리에 맞는 팩이 있는지 시작하고 몇 초 뒤에 한 번 봐요. 있으면 그 언어로 쓴 카드로
  권하고, 거절하면 다시 권하지 않아요. `ko-KR`에는 `ko`가 맞고, `zh-TW`에 `zh-Hans`는 맞지 않아요(글자가 달라요).
- 폴더에서 불러온 팩도 설정에서 고를 수 있어서, 번역하면서 바로 볼 수 있어요. 고친 내용은 다시 시작하면 보여요.
- 코드 확장은 `baton.language`로 언어를 알 수 있어요. 도우미 프로세스는 `BATON_LANGUAGE_PACK`으로 팩 파일의 경로를 받아요.

## 예로 확인하기
Baton이 만들 확장이 아니라, 일반 도구만으로 만들 수 있는지 확인하는 기준이에요.

| 확장 | 쓰는 권한 | 쓰는 화면 |
| --- | --- | --- |
| 로컬 웹 서버 | `server`, `files.read` | 사이드 탭의 시작/멈춤 버튼과 주소 |
| API 요청 | `http: "ask"`, `secrets` | 사이드 탭에 요청 목록, 본문 탭에 `form`과 응답 `code` |
| DB 시험 | `socket`, `secrets` | 사이드 탭에 연결과 테이블, 본문 탭에 쿼리 `code`와 결과 `table` |
| Discord 활동 표시 | `ipc: ["discord"]`, `editor.active`, `background` | 화면 없음 |

- **웹 서버**는 다른 기기에서 접속할 수 없고, 다른 사이트가 몰래 접근하지 못하게 `Host`를 확인해요. `.env*` 같은
  파일은 내보내지 않아요. 확장을 끄거나 앱을 닫으면 서버도 닫혀요.
- **DB**는 확장이 소켓 위에 통신 규약을 직접 구현하거나 순수 JS 드라이버를 번들에 넣어요. Node의 `net`에 기대는 드라이버는
  연결 부분을 `baton.socket`으로 바꿔야 해요. Baton은 쿼리 내용을 모르므로 읽기 전용은 DB 계정으로 지켜야 해요.
- **`npm run dev`처럼** 개발 서버를 실행하는 일은 확장이 아니라 편집기의 실행 버튼(▶)으로 해요.

## 안정성
- 한 번의 계산은 2초, 메모리는 64 MB까지. 넘으면 그 확장만 멈추고 화면에 이유와 "다시 시작"을 보여줘요.
- 5분 안에 세 번 멈추면 자동으로 끄고 알려요.
- 화면이 보이지 않으면 갱신하지 않아요. 오래 쓰지 않은 확장을 내리는 것은 아직 없어요. 만들면 `background`나 열린 서버, 연결이 있는 것은 남겨 둬요.
- `api`는 숫자 하나예요. 더하는 변경은 같은 숫자로, 깨는 변경은 새 숫자로 하고 이전 숫자를 최소 한 버전 더 지원해요.

## 배포
- 지금 확장 목록(sha256 확인)을 그대로 써요. 코드 확장은 소스 저장소 주소가 있어야 하고, 처음에는 Pull request로 받아 사람이 검토해요.
- 코드 확장은 목록에 **커뮤니티** 표시를 하고 제작자를 보여줘요. Baton이 만든 것만 **공식**이에요.
- 문제가 있는 버전은 목록의 차단 표로 막아요. 앱은 목록을 읽을 때 그 버전을 끄고 이유를 알려요.
- 만드는 동안에는 "폴더에서 확장 불러오기"로 바로 시험해요. 저장하면 다시 불러오고, 기록은 로그 탭에 나와요.

## 만드는 순서
1. **뼈대(끝, Windows와 Linux 확인 남음)**: 도우미 프로세스와 엔진, 한도, 사이드 탭, 본문 탭, 명령, `list`와 안내 화면, 저장 공간, 알림과 확인 창.
2. **만드는 환경(끝)**: 폴더에서 확장 불러오기와 자동 다시 불러오기, 기록, TypeScript 타입, 시작용 예제, 개발 가이드.
3. **권한**: 설치 화면, `files.read`, `files.write`, `editor.active`, `git.read`, `history.read`.
4. **화면**: `form`, `code`, `table`, `split`, `markdown`.
5. **연결(끝, Windows와 Linux 확인 남음)**: `http`, `secrets`, `socket`, `server`, `ipc`, `background`.
   npm 패키지를 덜 고치고 쓰도록 웹 표준 `fetch`와 Node `net`/`tls`를 흉내 내는 호환 모듈도 검토해요(어떤 패키지까지 되는지 시험).
6. **공개**: 예로 든 네 가지를 작은 예제로 만들어 부족한 점을 고친 뒤, 형식을 고정하고 외부 확장을 받아요.

## 정한 것과 정해야 할 것
- **정함(2026-12-27):** 확장은 컴퓨터의 프로그램을 실행할 수 없어요. 그래서 실행 방식은 QuickJS예요. Node를 쓰면 이것을 막을 수 없어요.
- **정함(2026-12-27):** QuickJS로 계속 만들고, 막히는 일이 생기면 그때 Node.js로 바꾸는 것을 다시 살펴봐요. Node를 넣으면 앱이 약 100 MB 커지고 위의 결정도 다시 정해야 해요.
- **정함(2026-12-27):** Baton은 확장을 만드는 환경을 제공하고, 기능은 사용자가 확장으로 만들어요.
- **공개 전에 정함, 목록 등록:** 처음에는 사람이 검토하기(제안).
