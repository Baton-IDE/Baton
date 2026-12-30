# Baton 확장 만들기

[English](GUIDE.md)

설명 파일 하나와 JavaScript 파일 하나로 Baton에 화면과 명령을 더할 수 있어요. 이 안내서는 Baton의 코드를 본 적이 없어도 따라 할 수 있게 썼어요.
전체 타입과 설명은 새 확장 폴더에 함께 들어 있는 [`baton.d.ts`](types/baton.d.ts)에 있어요.

> 아직 만드는 중인 기능이라 형식이 바뀔 수 있어요. 만드는 동안에는 내 컴퓨터의 폴더에서 불러와 써요. 다른 사람과 나누려면 [배포하기](#다른-사람에게-배포하기)를 보세요.

## 무엇을 더할 수 있나요

- **사이드바 화면**: 파일, 검색처럼 왼쪽에 아이콘이 생기고, 누르면 목록, 입력 양식, 표 같은 [화면](#화면)이 나와요.
- **탭 화면**: 파일처럼 본문에 열려요. 같은 화면을 여러 탭으로 열 수 있어요.
- **명령**: 버튼, 행, 메뉴, 명령 팔레트에서 실행해요.
- 그 안에서 값 저장하기, 알림과 대화 상자 띄우기, 폴더의 파일을 편집기로 열기를 할 수 있어요.
- 사용자가 [허락](#권한)하면 폴더의 파일을 읽고 바꾸기, Git 기록과 수정 기록 읽기, 지금 연 파일 알기, [웹 요청 보내기](#웹-요청과-비밀번호), [서버에 직접 연결하기](#서버에-직접-연결하기소켓), [이 컴퓨터에 웹 서버 열기](#로컬-웹-서버), [이 컴퓨터의 앱과 연결하기](#이-컴퓨터의-앱과-연결하기)도 할 수 있어요.

확장은 **무엇을 보여줄지만 데이터로** 돌려주고, 그리는 일은 Baton이 해요. 그래서 HTML이나 CSS는 없고, 어떤 테마에서도 Baton과 어울려요.

## 빠른 시작

1. 명령 팔레트(macOS `⌘⇧P`, 그 밖 `Ctrl+Shift+P`)에서 **새 확장 만들기…**를 실행하고 이름과 폴더를 정하세요. 메모를 적어 두는 예제가 만들어져요.
2. 사이드바에 새로 생긴 아이콘을 눌러 메모를 추가해 보세요.
3. 그 폴더의 `main.js`를 고치고 저장하세요. 1초쯤 뒤에 바뀐 확장으로 다시 시작해요. 빌드는 필요 없어요.

이미 만들어 둔 폴더는 **확장** 탭 위쪽의 **+** 버튼이나 명령 팔레트의 **폴더에서 불러오기…**로 불러와요. `extension.json`이 바로 들어 있는 폴더를 고르세요.

Baton은 폴더를 복사해서 설치하고, 폴더가 바뀌면 다시 복사해요.

- `.`으로 시작하는 이름, `node_modules`, 링크, 1 MB가 넘는 파일은 복사하지 않아요.
- 고친 `extension.json`에 오류가 있거나 시작 파일이 없으면 이유를 알려주고, 마지막으로 잘 된 확장을 그대로 둬요.
- **목록에서 빼기**를 눌러도 여러분의 폴더는 지우지 않아요.
- Baton 창이 다른 창에 완전히 가려지면 확인을 쉬고, 다시 보일 때 바로 불러와요.
- 불러온 뒤에 `id`를 바꾸면 폴더에서 다시 불러오고, 예전 것은 목록에서 빼세요.

### 가장 작은 확장

파일 두 개면 돼요. `extension.json`:

```json
{
  "id": "hello",
  "name": "인사",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [{ "id": "main", "title": "인사", "icon": "heart" }]
  }
}
```

`main.js`:

```js
baton.views.provide("main", () => ({
  body: { type: "message", text: `${baton.workspace.name} 폴더를 열었어요.` },
}));
```

## extension.json

```json
{
  "id": "my-notes",
  "name": "내 메모",
  "version": "0.1.0",
  "description": "열린 폴더마다 메모를 적어 둬요.",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [
      { "id": "notes", "title": "메모", "icon": "file-text", "place": "side" },
      { "id": "detail", "title": "메모 보기", "place": "tab" }
    ],
    "commands": [{ "id": "add", "title": "메모 추가" }]
  }
}
```

| 항목 | 뜻 |
| --- | --- |
| `id` | 확장을 구분하는 이름이에요. 영문 소문자, 숫자, `-`로 64자까지예요. 폴더 이름과 달라도 돼요. |
| `name`, `version` | 보이는 이름과 버전(`1.2.3`)이에요. `id`와 함께 꼭 있어야 해요. |
| `description`, `publisher`, `author`, `license`, `homepage` | 소개예요. 없어도 돼요. |
| `baton` | 필요한 가장 낮은 Baton 버전이에요. 더 낮은 Baton에서는 설치되지 않아요. 없어도 돼요. |
| `contributes.code.api` | 확장이 쓰는 기능의 판이에요. 지금은 `1`만 있어요. |
| `contributes.code.main` | 시작 파일이에요. 확장 폴더부터의 경로를 `/`로 나눠 적어요. 예: `dist/main.js` |
| `contributes.code.permissions` | 확장이 요청하는 [권한](#권한)이에요. 없어도 돼요. |
| `contributes.views` | 화면이에요. 16개까지예요. |
| `views[].place` | `side`(사이드바, 기본값) 또는 `tab`(본문 탭)이에요. |
| `views[].icon` | [아이콘 이름](#아이콘-이름)이에요. 없으면 `blocks`예요. |
| `contributes.decorations` | [편집기를 칠하는](#편집기-칠하기) 기능이에요. 8개까지예요. |
| `contributes.settings` | 사용자가 확장 페이지에서 바꾸는 [설정](#설정)이에요. 50개까지예요. |
| `contributes.commands` | 명령 팔레트에 나올 명령이에요. 100개까지예요. 버튼에서만 쓰는 명령은 적지 않아도 돼요. |

화면과 명령의 `id`는 영문자, 숫자, `.`, `-`, `_`로 64자까지고, 서로 겹치면 안 돼요(화면끼리, 명령끼리).

## 언제 시작하고 멈추나요

확장은 Baton을 켤 때가 아니라 **화면이 처음 보이거나, 명령을 처음 실행하거나, [칠할 파일](#편집기-칠하기)이 처음 보일 때** 시작해요([`background` 권한](#화면이-닫혀-있어도-동작하기)이 있으면 저절로 시작해요). 그때 `main.js`를 처음부터 끝까지 한 번 실행해요.
화면과 명령은 이때 바로 등록하세요. 확장의 화면은 폴더를 열었을 때만 보여요.

```js
// 좋아요: 파일이 실행되면서 바로 등록해요.
baton.commands.on("hello", () => baton.ui.toast("안녕하세요!"));
```

시작한 뒤에는 화면이 가려져도 계속 켜져 있어요. 끄기, 지우기, 업데이트, 저장해서 다시 불러오기, Baton 닫기 때 멈춰요. 멈추면 변수에 둔 값은
사라지니, 남겨야 하는 값은 [저장소](#저장하기)에 두세요.

[한도](#한도)를 넘기면 Baton이 그 확장만 멈추고, 화면에 이유와 **다시 시작** 버튼을 보여줘요. 5분 안에 세 번 멈추면 저절로 다시 시작하지 않아요.
코드를 고쳐 저장하거나 **다시 시작**을 누르면 다시 켜져요.

### 화면이 닫혀 있어도 동작하기

`background` [권한](#권한)을 허락받으면 화면을 열지 않아도 **저절로 시작해요**.

- Baton을 켜고 3초쯤 뒤에 시작해요. 그 뒤에 설치하거나, 사용으로 바꾸거나, 업데이트하거나, 사용자가 이 권한을 켜면 바로 시작해요.
- 오류나 한도로 멈추면 5초 뒤에 다시 시작해요. 5분 안에 세 번 멈추면 그만둬요. 시작 파일을 읽지 못하면 다시 해 보지 않아요.
- 사용자가 이 권한을 끄면, 화면이 보이지 않는 확장은 멈추고 다음에 필요할 때 시작해요.
- Baton을 닫으면 멈춰요. Baton 없이 확장만 돌지는 않아요.

**화면이 닫혀 있는 동안에도 할 일이 있을 때만** 요청하세요. Discord 활동 표시나 주기적인 확인이 그런 일이에요. 화면을 열 때 내용을 불러오면
되는 확장에는 필요 없어요.

- 열린 폴더가 없을 때도 시작해요. `baton.workspace.name`이 `null`일 수 있으니, 폴더가 필요한 일은 [폴더가 열린 뒤](#폴더가-바뀔-때)에 하세요.
- 타이머는 느리게 두세요. 확인은 1분에 한 번이면 대부분 충분하고, 연결에 실패했을 때도 쉬었다가 다시 시도하세요.
- 허락받지 못해도 화면을 열면 동작하게 만드세요.

## 화면

`baton.views.provide(id, 함수)`로 등록해요. 화면이 보일 때, `refresh`할 때, 다른 폴더를 열 때 Baton이 함수를 불러요. 30초 안에 돌려줘야 해요.

```js
let count = 0;
baton.views.provide("main", () => ({
  toolbar: [{ icon: "plus", label: "하나 더하기", command: "more" }],
  body: { type: "message", text: `지금은 ${count}이에요.` },
}));
baton.commands.on("more", async () => {
  count += 1;
  await baton.views.refresh("main"); // 값이 바뀌었다고 알려야 화면이 바뀌어요.
});
```

돌려주는 값은 `{ title?, toolbar?, banner?, version?, body }`예요. `title`은 탭의 이름이고 사이드바에서는 쓰지 않아요. `toolbar`는 위쪽의
아이콘 버튼이에요. `body.type`으로 목록, 입력 양식, 표, 코드, 마크다운 등을 고르고, [`banner`](#위쪽-알림-banner)와
[`version`](#적은-값은-언제-바뀌나요)은 아래에서 설명해요.
모르는 항목은 무시해요. 하지만 아는 항목의 형식이 틀리면(예: 없는 `tone`) 화면 대신 오류가 나와요.

### 안내: `type: "message"`

보여줄 것이 없을 때 글 한 줄과 버튼 하나를 가운데에 보여줘요.

```js
baton.views.provide("main", () => ({
  body: {
    type: "message",
    text: "아직 아무것도 없어요.",
    button: { label: "추가", command: "add" },
  },
}));
```

### 목록: `type: "list"`

`rows`에 행을, `sections`에 접을 수 있는 구역을 적어요. 둘 다 있으면 `rows`가 위에 나와요.

```js
baton.views.provide("main", () => ({
  body: {
    type: "list",
    rows: [{ id: "readme", file: "README.md", title: "README.md", open: { path: "README.md" } }],
    sections: [
      {
        id: "todo",
        title: "할 일",
        rows: [
          { id: "t1", icon: "square", title: "문서 쓰기", subtitle: "이번 주", detail: "2일" },
          { id: "t2", icon: "check", title: "이름 정하기", tone: "muted" },
        ],
      },
      { id: "done", title: "끝난 일", collapsed: true, rows: [] },
    ],
  },
}));
```

행에 적을 수 있는 것이에요. `id`와 `title`만 꼭 있으면 돼요.

| 항목 | 뜻 |
| --- | --- |
| `id` | 화면 안에서 겹치지 않는 값이에요. 새로 그려도 선택과 접힘이 이어지게, 순서 번호 대신 바뀌지 않는 값을 쓰세요. |
| `title` | 제목이에요. |
| `subtitle` | 제목 뒤에 흐리게 나와요. |
| `detail` | 오른쪽 끝에 흐리게 나와요. |
| `icon` | 아이콘 이름이에요. |
| `file` | 파일 경로예요. `icon` 대신 그 파일 종류의 아이콘이 나와요. |
| `tone` | 제목과 아이콘 색의 뜻이에요: `normal`, `muted`, `accent`, `ok`, `warn`, `danger` |
| `tooltip` | 마우스를 올리면 나오는 설명이에요. |
| `actions` | 마우스를 올리면 오른쪽에 나오는 아이콘 버튼이에요. 3개까지예요. |
| `menu` | 오른쪽 클릭 메뉴예요. 30개까지예요. |
| `open` | 누르면 열어요: 파일 `{ path, line? }` 또는 내 탭 `{ view, key?, title?, params? }` |
| `command` | 누르면 실행해요: `{ command, args? }`. `open`이 있으면 `open`만 써요. |
| `children` | 아래에 접히는 행이에요. |
| `collapsed` | `true`면 `children`이 처음에 접혀 있어요. |

```js
baton.views.provide("tree", () => ({
  body: {
    type: "list",
    rows: [
      {
        id: "src",
        icon: "folder",
        title: "src",
        children: [
          {
            id: "src/main.rs",
            file: "src/main.rs",
            title: "main.rs",
            detail: "12",
            open: { path: "src/main.rs", line: 12 },
            actions: [{ icon: "copy", label: "이름 알리기", command: "tell", args: { name: "main.rs" } }],
            menu: [{ label: "숨기기", command: "hide", args: { name: "main.rs" }, danger: true }],
          },
        ],
      },
    ],
  },
}));
```

### 입력 양식: `type: "form"`

입력 칸과 버튼을 보여줘요. 적은 값은 명령이 **두 번째 인자**의 `values`로 받아요. 이름은 입력의 `id`예요.

```js
baton.views.provide("main", () => ({
  body: {
    type: "form",
    fields: [
      {
        type: "row",
        fields: [
          { type: "select", id: "method", value: "GET", small: true, options: [{ value: "GET" }, { value: "POST" }] },
          { type: "text", id: "url", label: "주소", placeholder: "https://" },
        ],
      },
      { type: "text", id: "memo", label: "메모", multiline: true },
      { type: "check", id: "keep", label: "기록 남기기", value: true },
      { type: "note", text: "아직은 보내지 않고 기록만 해요.", tone: "muted" },
    ],
    buttons: [{ label: "보내기", command: "send", primary: true }],
    submit: { command: "send" },
  },
}));

baton.commands.on("send", async (args, { values }) => {
  if (!values.url) return baton.ui.toast("주소를 적어 주세요.", { tone: "warn" });
  if (values.keep) console.log(values.method, values.url, values.memo);
});
```

`fields`에는 입력을, `buttons`에는 버튼을 적어요(`primary`가 주 버튼이에요). `submit`은 한 줄 입력에서 Enter, 어디서나 `⌘/Ctrl+Enter`를
누르면 실행해요.

| `type` | 항목 | `values`에 오는 값 |
| --- | --- | --- |
| `text` | `id`, `label?`, `value?`, `placeholder?`, `multiline?`, `password?`, `small?`, `disabled?` | 글 |
| `select` | `id`, `options: [{ value, label? }]`, `label?`, `value?`, `change?`, `small?`, `disabled?` | 고른 항목의 `value`(글) |
| `check` | `id`, `label`, `value?`, `change?`, `disabled?` | `true` 또는 `false` |
| `note` | `text`, `tone?` | 없어요(설명 글) |
| `row` | `fields`(옆으로 나란히, `row`는 안 돼요) | 안에 든 입력마다 |

- `change`는 사용자가 다른 것을 고르거나 켜고 끌 때 실행할 명령 `{ command, args? }`예요. 고른 값에 따라 화면을 바꿀 때 써요.
- `small`은 `row` 안에서 짧은 말이 들어갈 만큼만 차지해요.
- `id`는 화면의 입력과 `code`를 통틀어 겹치지 않게 적으세요.

#### 적은 값은 언제 바뀌나요

글자를 적을 때마다 확장을 부르지 않아요. 확장은 명령을 실행할 때 `values`로 받아요. 화면을 다시 보내도(`refresh`) 사용자가 적은 값은
그대로이고, 다음 때만 바뀌어요.

- 어떤 입력의 `value`를 **전에 보낸 것과 다르게** 보내면 그 입력만 새 값이 돼요. 같은 `value`를 다시 보내면 적은 값이 남아요.
- 화면의 `version`(숫자나 글 아무거나)을 바꾸면 모든 입력과 `code`가 보낸 값으로 돌아가요. 보낸 뒤에 양식을 비울 때 써요.

```js
let sent = 0;
baton.views.provide("main", () => ({
  version: sent, // 바뀌면 입력이 비워져요.
  body: {
    type: "form",
    fields: [{ type: "text", id: "memo", label: "메모" }],
    submit: { command: "add" },
  },
}));
baton.commands.on("add", async (args, { values }) => {
  if (!values.memo) return;
  console.log(values.memo);
  sent += 1;
  await baton.views.refresh("main");
});
```

- 보내는 동안 양식 대신 `loading`을 보여줘도 돼요. 같은 입력을 다시 보내면 적은 값이 돌아와요. 빠져 있는 동안에는 `values`에 없어요.
- 값은 메모리에만 있고 Baton이 저장하거나 기록하지 않아요. 다른 폴더를 열거나 Baton을 닫으면 사라져요.
- `password` 입력은 점으로 보일 뿐, 확장은 `values`에서 그대로 읽어요. [저장소](#저장하기)에 넣거나 기록에 남기지 마세요.

### 표: `type: "table"`

열과 행을 보여줘요. 정렬, 열 너비 바꾸기, 셀과 행 복사는 Baton이 해요. 정렬은 **보낸 행만** 해요.

```js
let shown = 50;
const numbers = Array.from({ length: 200 }, (_, i) => i + 1);

baton.views.provide("main", () => ({
  body: {
    type: "table",
    columns: [{ title: "수", align: "right", width: 80 }, { title: "제곱", align: "right" }, { title: "짝수" }],
    rows: numbers.slice(0, shown).map((n) => ({ id: String(n), cells: [n, n * n, n % 2 === 0] })),
    more: shown < numbers.length ? { label: "더 보기", command: "more" } : undefined,
    empty: "보여줄 수가 없어요.",
  },
}));
baton.commands.on("more", async () => {
  shown += 50;
  await baton.views.refresh("main");
});
```

| 항목 | 뜻 |
| --- | --- |
| `columns` | `{ title, width?, align?, editable?, nullable? }`. `width`는 처음 너비(픽셀), `align`은 `left`(기본값)나 `right`, `editable`은 그 열의 셀을 고칠 수 있게 하고, `nullable`은 `null`로 비울 수도 있게 해요. |
| `rows` | `{ id?, cells, tone?, menu?, open?, command? }`. `open`과 `command`는 더블 클릭이나 Enter에 동작해요. |
| `cells` | 열 순서대로 글, 숫자, `true`/`false`, `null`을 적어요. 객체나 배열은 JSON 글로 보여요. |
| `id` | 화면을 새로 보내도 선택이 이어지게 하고, 셀을 고칠 때 어느 행인지 알려줘요. |
| `more` | 마지막 행 아래의 버튼이에요. 많은 행은 나눠 보내고, 누르면 더 붙여 보내세요. |
| `empty` | 행이 없을 때의 글이에요. |
| `edit` | `{ command, args? }`. `editable`인 열의 셀을 고치면 실행돼요. |

#### 셀 고치기

사용자가 표 안에서 셀을 바로 고치게 하려면 해당 열에 `editable: true`를 적고, 각 행에 겹치지 않는 `id`를 주고, 표에 `edit`을 넣으세요.
사용자는 더블 클릭, `F2`, `Enter`(행에 `open`이나 `command`가 없을 때), 또는 오른쪽 클릭 메뉴로 고치기 시작해요. `nullable: true`인 열에서는 **NULL로 설정**도 고를 수 있어요.

바뀐 값을 저장하면 Baton은 두 번째 인자에 `edit: { row, column, value, old }`를 넣어 `edit` 명령을 실행해요. `value`는 항상 적은 글자열이거나 `null`이니 숫자나 불리언은 명령 안에서 확인하고 바꾸세요. 명령이 오류를 던지면 원래 값이 돌아오고 오류가 알림으로 떠요. 줄바꿈이 있는 글, 객체나 배열, 1,000자에서 잘린 글은 그 자리에서 고칠 수 없어요.

```js
const items = [
  { id: "1", name: "사과", count: 3, note: null },
  { id: "2", name: "배", count: 5, note: "잘 익음" },
];

baton.views.provide("main", () => ({
  body: {
    type: "table",
    columns: [
      { title: "이름", editable: true },
      { title: "개수", align: "right", editable: true },
      { title: "메모", editable: true, nullable: true },
    ],
    rows: items.map((item) => ({
      id: item.id,
      cells: [item.name, item.count, item.note],
    })),
    edit: { command: "items.edit" },
  },
}));

baton.commands.on("items.edit", async (_args, { edit }) => {
  if (!edit) return;
  const item = items.find((one) => one.id === edit.row);
  if (!item) throw new Error("그 행이 이제 없어요.");
  if (edit.column === 0) {
    if (!edit.value || !edit.value.trim()) throw new Error("이름은 비울 수 없어요.");
    item.name = edit.value;
  } else if (edit.column === 1) {
    const count = edit.value === null || edit.value.trim() === "" ? NaN : Number(edit.value);
    if (!Number.isInteger(count) || count < 0) throw new Error("0 이상의 정수를 적으세요.");
    item.count = count;
  } else if (edit.column === 2) {
    item.note = edit.value;
  }
  await baton.views.refresh("main");
});
```

### 코드: `type: "code"`

문법 색이 있는 글을 보여줘요. `language`는 이름(`rust`)이나 파일 확장자(`rs`)로 적어요. 긴 줄을 접으려면 `wrap: true`예요.

```js
baton.views.provide("main", () => ({
  body: { type: "code", language: "json", text: JSON.stringify({ name: "바톤" }, null, 2) },
}));
```

`id`를 적으면 사용자가 고칠 수 있고, 명령이 `values[id]`로 글을 받아요. 그때는 `placeholder`와 `submit`(`⌘/Ctrl+Enter`)도 쓸 수 있어요.
고친 글은 [입력과 같은 규칙](#적은-값은-언제-바뀌나요)으로 남아요.

```js
baton.views.provide("main", () => ({
  body: { type: "code", id: "sql", language: "sql", text: "select 1;", submit: { command: "run" } },
}));
baton.commands.on("run", (args, { values }) => console.log(values.sql));
```

#### 적는 동안 자동 완성

`id`가 있는 `code`는 이어서 적을 말을 추천할 수 있어요. `complete`를 적고, 같은 `id`로 `baton.views.complete`에 함수를 등록하세요.
Baton 0.3.7부터 되니 [`extension.json`](#extensionjson)에 `"baton": "0.3.7"`을 적으세요.

```js
const tables = ["users", "orders"];
baton.views.provide("main", () => ({
  body: { type: "code", id: "sql", language: "sql", text: "select * from ", complete: { id: "names" } },
}));
baton.views.complete("names", () => tables.map((label) => ({ label, kind: "table" })));
```

- Baton은 단어를 적기 시작할 때(숫자는 빼고)와 `Ctrl+Space`(macOS는 `⌥Esc`도)를 누를 때 물어요. `complete: { id: "names", triggers: ["."] }`처럼 `triggers`에 적은 글자를 쳐도 물어요.
- 함수는 `{ view, key, params, id, text, offset }`을 받아요. `text`는 전체 글이고, `text.slice(0, offset)`이 커서 앞의 글이에요. 사이드바에서는 `key`가 `""`예요.
- 적은 단어로 시작하는 것만이 아니라 **그 자리에 올 수 있는 것을 모두** 돌려주세요. 단어를 이어 적는 동안에는 다시 묻지 않고 Baton이 목록을 걸러요.
- `null`이나 빈 목록이면 아무것도 추천하지 않아요. 한 번에 5,000개까지예요.
- 목록이 빨리 나와야 하니, 데이터베이스의 테이블처럼 가져오는 데 오래 걸리는 것은 매번 서버에 묻지 말고 메모리에 두세요. 커서가 다른 곳으로 간 뒤에 온 답은 보이지 않아요.

하나하나는 글이거나 아래 항목을 가진 객체예요. 글은 `label`만 있는 객체와 같아요.

| 항목 | 뜻 |
| --- | --- |
| `label` | 보이는 이름이에요. 사용자가 적는 말과 비교해요. |
| `kind` | 무엇인지 정해요. `text`(기본), `keyword`, `function`, `variable`, `value`, `type`, `schema`, `table`, `column` 중 하나예요. `detail`이 없으면 이름 옆에 보여요. |
| `detail` | 열의 타입처럼, 이름 옆에 흐리게 보여요. |
| `info` | 고른 것의 설명으로, 목록 옆에 마크다운으로 보여요. |
| `insert` | 넣을 글이에요. 없으면 `label`이에요. |
| `from` | 바꿀 글이 시작하는 `text` 안의 위치예요. 끝은 커서예요. 없으면 단어(글자, 숫자, `_`, `$`)의 시작이에요. |

#### 커서와 선택

명령은 두 번째 인자로 `values`와 함께 `selections`를 받아요. 그 화면의 `id` 있는 `code`마다 `{ start, end, cursor }`예요.
JavaScript 문자열의 위치라서 `values[id].slice(start, end)`가 선택한 글이에요. 선택한 것이 없으면 `start`와 `end`가 같고, `cursor`는 `start`나 `end`예요.
Baton 0.3.7부터 돼요.

```js
baton.commands.on("run", (args, { values, selections }) => {
  const text = String(values.sql ?? "");
  const at = selections.sql;
  console.log(at && at.start < at.end ? text.slice(at.start, at.end) : text);
});
```

한 번도 보인 적 없는 `code`는 들어 있지 않아요. 명령 팔레트나 `baton.commands.run`으로 실행하면 `selections`는 `{}`예요.

### 마크다운: `type: "markdown"`

설명이나 도움말처럼 꾸민 글에 좋아요. 링크는 시스템 브라우저로 열리고, **이미지는 보이지 않아요.**

```js
baton.views.provide("main", () => ({
  body: {
    type: "markdown",
    text: "# 도움말\n\n- **새로고침**을 누르면 다시 읽어요.\n- [Baton 저장소](https://github.com/Baton-IDE/Baton)",
  },
}));
```

### 화면 나누기: `type: "split"`

화면을 둘로 나눠요. `first`와 `second`에는 `body`에 넣는 것을 그대로 넣을 수 있고, 다시 `split`을 넣어 세 겹까지 나눌 수 있어요.

```js
baton.views.provide("main", () => ({
  body: {
    type: "split",
    direction: "right",
    size: 0.3,
    first: { type: "list", rows: [{ id: "a", title: "첫 번째 글" }] },
    second: { type: "markdown", text: "# 첫 번째 글" },
  },
}));
```

| 항목 | 뜻 |
| --- | --- |
| `direction` | `down`(기본값)은 위아래, `right`는 좌우예요. |
| `size` | 처음에 `first`가 차지하는 비율이에요. 0.1~0.9고 기본값은 0.5예요. 사용자가 나누는 선을 옮길 수 있어요. |

`values`에는 나눈 모든 부분의 값이 함께 와요.

### 기다리는 중: `type: "loading"`

오래 걸리는 일을 하는 동안 보여줘요. `text`는 없어도 돼요. 일이 끝나면 `refresh`해서 결과를 보내세요.

```js
let loading = false;
let result = "아직 읽지 않았어요.";

baton.views.provide("main", () => ({
  toolbar: [{ icon: "refresh-cw", label: "읽기", command: "load" }],
  body: loading ? { type: "loading", text: "읽는 중이에요." } : { type: "message", text: result },
}));
baton.commands.on("load", async () => {
  loading = true;
  await baton.views.refresh("main");
  await new Promise((resolve) => setTimeout(() => resolve(null), 1000)); // 오래 걸리는 일 대신이에요.
  result = "다 읽었어요.";
  loading = false;
  await baton.views.refresh("main");
});
```

### 위쪽 알림: `banner`

`body`를 그대로 둔 채 위에 알림을 보여줘요. 실패한 이유를 알릴 때 좋아요. `{ text, tone?, button? }`예요.

```js
let failed = true;
baton.views.provide("main", () => ({
  banner: failed ? { text: "읽지 못했어요.", tone: "danger", button: { label: "다시 시도", command: "retry" } } : undefined,
  body: { type: "list", rows: [{ id: "old", title: "전에 읽은 항목" }] },
}));
baton.commands.on("retry", async () => {
  failed = false;
  await baton.views.refresh("main");
});
```

### 버튼

도구 모음, `actions`, `menu`, 안내와 `banner`의 `button`, 양식의 `buttons`, 표의 `more`는 모두
`{ label, command, args?, icon?, danger?, disabled?, primary? }`예요.
도구 모음과 `actions`에는 아이콘만 보이니 `icon`을 꼭 적으세요. 거기에는 `danger`가 적용되지 않아요. `primary`는 양식의 주 버튼이에요.
명령이 끝날 때까지 같은 버튼은 다시 눌리지 않아요.

### 탭 화면

`place`가 `tab`인 화면은 행의 `open`이나 `baton.views.open`으로 열어요. `key`가 같으면 이미 열린 탭으로 가고, 다르면 새 탭이 생겨요.
`params`는 화면 함수가 그대로 받아요.

```js
baton.commands.on("show", ({ id }) =>
  baton.views.open({ view: "detail", key: id, title: "메모", params: { id } }),
);
baton.views.provide("detail", ({ key, params }) => ({
  title: `메모 ${params.id}`,
  body: { type: "list", rows: [{ id: "key", title: "key", subtitle: key }] },
}));
```

열린 탭은 Baton을 다시 켤 때 `params`와 함께 되살아나요. `params`가 64 KB를 넘는 탭은 되살아나지 않으니, 내용은 저장소에 두고 `id`만 넘기세요.
`baton.views.refresh("detail")`은 그 화면의 탭을 모두, `refresh("detail", key)`는 탭 하나만 새로 그려요.

#### 탭을 닫았을 때

`baton.views.onClose`는 사용자가 탭 화면을 닫은 뒤에 함수를 불러요. 그 탭을 위해 연 연결을 닫을 때처럼 써요. Baton 0.3.7부터 돼요.

```js
baton.views.onClose(({ view, key }, { values }) => console.log("닫음", view, key, values));
```

- 첫 번째 인자는 탭의 `{ view, key, params }`예요. 두 번째 인자의 `values`에는 그 탭에 적은 값이 있어요.
- 탭이 닫히는 것을 막을 수는 없어요.
- Baton을 끌 때, 다른 폴더를 열 때, 확장이 실행 중이 아닐 때는 **부르지 않아요**. 그러니 무언가를 저장하는 일을 여기에 맡기지 마세요. 소켓은 확장이 멈추면 어차피 닫혀요.
- 그만 듣고 싶으면 `onClose`가 돌려준 함수를 부르세요.

### 예제: 찾아보는 탭

위의 것을 모은 예제예요. 위에는 찾을 말을 적는 `code`, 아래에는 결과 `table`이 있는 탭이에요. 여기서는 네트워크 없이 코드에 적어 둔
목록에서 찾아요. `extension.json`:

```json
{
  "id": "fruit-search",
  "name": "과일 찾기",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [{ "id": "search", "title": "과일 찾기", "place": "tab" }],
    "commands": [{ "id": "open", "title": "과일 찾기 열기" }]
  }
}
```

`main.js`:

```js
const fruits = [
  { name: "사과", color: "빨강", price: 1200 },
  { name: "바나나", color: "노랑", price: 800 },
  { name: "딸기", color: "빨강", price: 3000 },
];
let query = "빨강";

/** 이름이나 색에 `word`가 든 과일이에요. 비어 있으면 모두예요. @param {string} word */
const find = (word) => fruits.filter((fruit) => `${fruit.name} ${fruit.color}`.includes(word.trim()));

baton.commands.on("open", () => baton.views.open({ view: "search", title: "과일 찾기" }));

baton.views.provide("search", () => ({
  toolbar: [{ icon: "play", label: "찾기", command: "run" }],
  body: {
    type: "split",
    size: 0.3,
    first: { type: "code", id: "query", text: query, placeholder: "이름이나 색", submit: { command: "run" } },
    second: {
      type: "table",
      columns: [{ title: "이름" }, { title: "색" }, { title: "값", align: "right" }],
      rows: find(query).map((fruit) => ({ id: fruit.name, cells: [fruit.name, fruit.color, fruit.price] })),
      empty: "찾은 과일이 없어요.",
    },
  },
}));

baton.commands.on("run", async (args, { values }) => {
  query = values.query ?? query; // 탭을 닫았다 다시 열어도 마지막에 찾은 말이 보여요.
  await baton.views.refresh("search");
});
```

명령 팔레트에서 **과일 찾기 열기**를 실행하고, 위에 `노랑`을 적은 뒤 `⌘/Ctrl+Enter`를 눌러 보세요.

### 예제: SQL 탭

위에는 쿼리, 아래에는 결과가 있는 탭이에요. **실행**(또는 `⌘/Ctrl+Enter`)은 선택한 글을, 선택한 것이 없으면 전체를 실행해요. 적는 동안 키워드와 테이블을 추천하고,
`users.` 뒤에서는 `users`의 열을 추천해요. 탭마다 연결이 하나씩 있고, 탭을 닫으면 닫혀요. `extension.json`:

```json
{
  "id": "sql-tab",
  "name": "SQL 탭",
  "version": "0.1.0",
  "baton": "0.3.7",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [{ "id": "query", "title": "SQL", "place": "tab" }],
    "commands": [{ "id": "open", "title": "새 SQL 탭" }]
  }
}
```

`main.js`:

```js
/** @typedef {{ columns: string[], rows: string[][] }} Result */
/** @typedef {{ run: (sql: string) => Promise<Result>, close: () => void }} Connection */

// 진짜 데이터베이스라면 연결한 뒤에 테이블과 열을 한 번 읽어 여기에 두세요.
/** @type {Record<string, Record<string, string>>} */
const schema = {
  users: { id: "integer", name: "text", email: "text" },
  orders: { id: "integer", user_id: "integer", total: "numeric" },
};
const keywords = ["select", "from", "where", "join", "on", "group by", "order by", "limit"];

/**
 * 자리만 채운 가짜예요. 여기에 `baton.socket`으로 내 데이터베이스의 프로토콜을 구현하세요(`socket` 권한도 요청해야 해요).
 * 무엇이 보내질지 볼 수 있게, 받은 쿼리를 그대로 돌려줘요.
 * @returns {Promise<Connection>}
 */
async function connect() {
  return {
    run: async (sql) => ({ columns: ["받은 쿼리"], rows: [[sql]] }),
    close: () => {}, // socket.close()
  };
}

/** 탭의 key마다 하나예요. @type {Map<string, Promise<Connection>>} */
const connections = new Map();
/** @type {Map<string, Result>} */
const results = new Map();

/** @param {string} key */
function connectionFor(key) {
  let connection = connections.get(key);
  if (!connection) {
    connection = connect();
    connections.set(key, connection);
    connection.catch(() => connections.delete(key)); // 다음에 다시 시도해요.
  }
  return connection;
}

baton.commands.on("open", () => baton.views.open({ view: "query", key: String(Date.now()), title: "SQL" }));

baton.views.provide("query", ({ key }) => {
  const result = results.get(key);
  const run = { command: "run", args: { key } };
  return {
    toolbar: [{ icon: "play", label: "실행", ...run }],
    body: {
      type: "split",
      size: 0.4,
      first: {
        type: "code",
        id: "sql",
        language: "sql",
        text: "select * from users;",
        submit: run,
        complete: { id: "sql", triggers: ["."] },
      },
      second: result
        ? { type: "table", columns: result.columns.map((title) => ({ title })), rows: result.rows.map((cells) => ({ cells })) }
        : { type: "message", text: "⌘/Ctrl+Enter를 누르면 쿼리를 실행해요." },
    },
  };
});

baton.views.complete("sql", ({ text, offset }) => {
  // `users.`나 `users.na` 뒤에서는 그 테이블의 열만 추천해요.
  const table = /(\w+)\.\w*$/.exec(text.slice(0, offset))?.[1];
  if (table) {
    return Object.entries(schema[table] ?? {}).map(([label, detail]) => ({ label, detail, kind: "column" }));
  }
  /** @type {Completion[]} */
  const tables = Object.keys(schema).map((label) => ({ label, kind: "table" }));
  /** @type {Completion[]} */
  const words = keywords.map((label) => ({ label, kind: "keyword" }));
  return [...tables, ...words];
});

baton.commands.on("run", async ({ key }, { values, selections }) => {
  const text = String(values.sql ?? "");
  const at = selections.sql;
  const sql = at && at.start < at.end ? text.slice(at.start, at.end) : text;
  if (!sql.trim()) return;
  const connection = await connectionFor(key);
  results.set(key, await connection.run(sql));
  await baton.views.refresh("query", key);
});

baton.views.onClose(({ view, key }) => {
  if (view !== "query") return;
  connections.get(key)?.then((connection) => connection.close()).catch(() => {});
  connections.delete(key);
  results.delete(key);
});
```

명령 팔레트에서 **새 SQL 탭**을 실행하고, 쿼리의 일부를 선택한 뒤 `⌘/Ctrl+Enter`를 눌러 보세요.

## 명령

```js
baton.commands.on("greet", (args) => baton.ui.toast(`안녕하세요, ${args?.name ?? "여러분"}!`));
```

함수는 버튼이나 행에 적은 `args`를 받아요. `args`가 없거나 명령 팔레트에서 실행하면 `null`을 받아요.

두 번째 인자의 `values`에는 명령을 실행한 화면의 [입력](#입력-양식-type-form)과 `id` 있는 [`code`](#코드-type-code)에 **지금 들어 있는 값**이
`id`를 이름으로 와요. 명령 팔레트나 `baton.commands.run`으로 실행하면 `{}`예요. 그러니 값이 없을 때도 생각해 두세요.
두 번째 인자에는 `code`에서 선택한 곳인 [`selections`](#커서와-선택)도 있어요.

```js
baton.commands.on("save", (args, { values }) => console.log(args, values.name ?? "(화면 없이 실행)"));
```

명령이 오류로 끝나면 Baton이 알림으로 보여줘요. 대화 상자를 기다리는 시간까지 10분 안에 끝나야 해요.
코드에서 다른 명령을 부를 때는 `await baton.commands.run("greet", { name: "바톤" })`을 써요. 이 확장의 명령만 부를 수 있어요.

## 권한

자기 화면, 명령, 알림, 저장소는 그냥 쓸 수 있어요. 폴더의 파일이나 Git 기록처럼 사용자의 것을 보려면 `extension.json`의
`contributes.code.permissions`에 적고, 사용자가 허락해야 해요.

```json
{
  "id": "todo-list",
  "name": "TODO 모아보기",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": {
        "files.read": ["**/*.rs", "docs/**"],
        "files.write": ["TODO.md"],
        "git.read": true,
        "history.read": true,
        "editor.active": true
      }
    },
    "views": [{ "id": "todos", "title": "TODO", "icon": "list-checks" }]
  }
}
```

| 권한 | 적는 값 | 할 수 있는 일 |
| --- | --- | --- |
| `files.read` | 경로 패턴 목록 | 그 파일을 읽고, 찾고, 바뀌면 알기 |
| `files.write` | 경로 패턴 목록 | 그 파일을 만들고, 고치고, 이름을 바꾸고, 휴지통으로 보내기 |
| `git.read` | `true` | Git 상태, 커밋 목록, 변경 내용 보기 |
| `history.read` | `true` | 히스토리 탭의 수정 기록 보기 |
| `editor.active` | `true` | 지금 앞에 보이는 파일의 경로와 언어 알기(내용은 아니에요) |
| `http` | 주소 목록 | 그 주소로 웹 요청 보내기([적는 방법](#웹-요청과-비밀번호)) |
| `secrets` | `true` | 비밀번호와 토큰을 보관하고, 값을 보지 않고 요청에 넣기 |
| `secrets.read` | `true` | 보관한 비밀번호의 값 읽기 |
| `socket` | 주소 목록 | 그 서버에 TCP/TLS로 직접 연결하기([적는 방법](#서버에-직접-연결하기소켓)) |
| `server` | `true` | 이 컴퓨터에서만 접속하는 [웹 서버](#로컬-웹-서버) 열기 |
| `ipc` | 앱 이름 목록(지금은 `"discord"`) | 이 컴퓨터에 켜 둔 [그 앱과 연결하기](#이-컴퓨터의-앱과-연결하기) |
| `background` | `true` | 화면을 열지 않아도 [저절로 시작해서 계속 동작하기](#화면이-닫혀-있어도-동작하기) |

- 경로 패턴은 열린 폴더부터 `/`로 나눠 적어요. `**`는 모든 파일이에요. 목록 하나에 50개까지, 하나에 200자까지예요.
- `"files.read": ["**"]`처럼 전부 요청하지 말고 **필요한 파일만** 적으세요. 사용자는 적힌 그대로를 보고 허락할지 정해요.
- 사용자는 확장이 무엇을 요청했는지 보고 허락해요. 확장 페이지에서 언제든 끌 수 있고, 허락이 바뀌면 켜져 있던 확장이 다시 시작해요.
- 업데이트로 **늘어난** 권한은 허락받기 전까지 꺼져 있어요. 전에 허락받은 것은 그대로 동작해요.
- 만드는 중인 확장도 같아요. `extension.json`에 권한을 더했다면 확장 페이지에서 허락해야 쓸 수 있어요.

허락받지 않은 요청은 이유가 적힌 `Error`를 던져요. 권한이 없어도 화면이 깨지지 않게 `try`/`catch`로 알려주세요.
`onChange`는 권한이 없으면 오류 없이 부르지 않기만 해요.

```js
baton.views.provide("todos", async () => {
  try {
    const hits = await baton.files.search({ query: "TODO", glob: "**/*.rs" });
    return {
      body: {
        type: "list",
        rows: hits.map((hit) => ({
          id: `${hit.path}:${hit.line}`,
          file: hit.path,
          title: hit.text.trim(),
          detail: String(hit.line),
          open: { path: hit.path, line: hit.line },
        })),
      },
    };
  } catch (error) {
    console.warn(error);
    return { body: { type: "message", text: "확장 페이지에서 파일 읽기를 허락해 주세요.", tone: "warn" } };
  }
});
```

### 항상 지키는 것

권한이 있어도 다음은 안 돼요.

- 열린 폴더 밖의 파일은 보거나 바꾸지 못해요. `..`과 폴더 밖으로 나가는 링크도 거절해요.
- `.git/`, `.baton/`, `.env`, `.env.*`, `.envrc`, `.npmrc`, `.netrc`, `.pypirc`, `.ssh/`, `.aws/`, `.gnupg/`과 개인 키(`id_rsa`, `*.pem`,
  `*.key` 등)는 읽지도 바꾸지도 못해요. 목록과 찾기, Git 결과에서도 빠져요.
- 저장하면 프로그램이 실행될 수 있는 도구 설정(`.claude/`, `.codex/`, `.gemini/`, `.cursor/`, `.vscode/`, `.idea/`, `.zed/`, `.husky/`,
  `.githooks/`, `.mcp.json`)과 에이전트에게 주는 지침(`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`)은 읽을 수만 있어요.
- 이름이 다른 비밀 파일(예: `credentials.json`)까지 막아 주지는 못해요. 꼭 필요한 경로만 요청하세요.

## 파일 읽고 쓰기

`files.read` 권한으로 `read`, `list`, `search`, `stat`을, `files.write` 권한으로 `write`, `rename`, `trash`를 써요.
`write`는 없는 폴더도 만들고, `rename`은 있는 파일을 덮어쓰지 않아요. `rename`과 `trash`는 파일 하나씩이에요.

```js
baton.commands.on("collect", async () => {
  const paths = await baton.files.list({ glob: "docs/**", limit: 100 });
  let index = "# 문서 목록\n\n";
  for (const path of paths) {
    const file = await baton.files.stat(path); // 없으면 null이에요.
    if (file) index += `- ${path} (${file.size}바이트)\n`;
  }
  await baton.files.write("TODO.md", index);
});

// 폴더의 파일이 바뀌면 화면을 다시 그려요. 무엇이 바뀌었는지는 알려주지 않아요.
baton.files.onChange(() => baton.views.refresh("todos"));
```

- `read`는 1 MB까지의 UTF-8 글만 읽어요.
- `list`와 `search`는 `.gitignore`를 따르고, `.`으로 시작하는 이름과 `node_modules`, `target` 같은 폴더를 빼요. `limit`에서 끊어요.
- `search`는 `{ path, line, text }` 목록을 주고, `regex`, `matchCase`, `wholeWord`, `glob`, `limit`을 정할 수 있어요.
- 큰 폴더에서 20초 안에 끝나지 않으면 오류가 나요. `glob`을 써도 폴더는 모두 둘러보니, 화면이 늦으면 결과를 변수에 두고 쓰세요.
- `Promise.all`로 많이 불러도 돼요. 파일, Git, 기록 요청은 한 번에 8개씩 순서대로 시작해요.
- 기다리는 사이에 다른 폴더를 열면 그 요청은 오류로 끝나요.

### 사용자가 고른 곳에 저장하기

`baton.files.saveAs({ name })`을 부르면 사용자가 시스템 저장 대화 상자에서 위치를 고르고, 확장이 글이나 바이너리 데이터를 원하는 크기만큼 나눠서 써요. 사용자가 매번 위치를 고르므로 권한이 필요 없고, 취소하면 `null`을 돌려줘요.

```js
baton.commands.on("exportCsv", async () => {
  const file = await baton.files.saveAs({ name: "export.csv" });
  if (!file) return;
  try {
    await file.write("id,name\n");
    for (let i = 1; i <= 100; i++) {
      await file.write(`${i},항목 ${i}\n`);
    }
    await file.close();
    await baton.ui.toast(`${file.name}에 저장했어요.`, { tone: "ok" });
  } catch (err) {
    await file.abort();
    throw err;
  }
});
```

- `file.name`에는 사용자가 고른 파일 이름만 들어 있고, 폴더 경로는 알려주지 않아요.
- `write`는 문자열(UTF-8)이나 바이너리 데이터(`Uint8Array`, `ArrayBuffer`, `DataView`)를 부른 순서대로 이어서 써요.
- `close()`가 끝나기 전에는 그 자리에 파일이 생기지 않아요(원래 있던 파일도 그대로예요). 쓰던 내용을 버리려면 `abort()`를 부르세요. 여러 번 불러도 괜찮아요.
- 한꺼번에 4개까지, 파일 하나에 최대 4 GB까지 저장할 수 있어요.

## SQLite 데이터베이스

`files.read` 권한으로 열린 폴더의 SQLite 데이터베이스 파일을 `baton.sqlite.open`으로 열 수 있어요. 쓰려면(`write: true`) 그 경로에 `files.read`와 `files.write` 권한이 모두 필요해요. `.git/`, `.baton/`, `.env*` 같은 보호 파일, 폴더 밖 경로, 폴더 밖으로 나가는 링크는 거절해요.

```js
/** @type {string[]} */
let tables = [];
/** @type {SqliteResult | null} */
let result = null;
let selected = "";

/** @param {SqliteValue} value @returns {Cell} */
function formatCell(value) {
  if (typeof value === "bigint") return value.toString();
  if (value instanceof Uint8Array) return `<${value.byteLength}바이트>`;
  return value;
}

baton.commands.on("inspect", async () => {
  const db = await baton.sqlite.open({ path: "data/app.db" });
  try {
    const list = await db.query(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    );
    tables = list.rows.map((row) => String(row[0]));
    selected = tables[0] ?? "";
    if (selected) {
      const escaped = selected.replace(/"/g, '""');
      result = await db.query(`SELECT * FROM "${escaped}"`, null, { limit: 200 });
    } else {
      result = null;
    }
  } finally {
    await db.close();
  }
  await baton.views.refresh("db");
});

baton.views.provide("db", () => ({
  toolbar: [{ icon: "refresh-cw", label: "불러오기", command: "inspect" }],
  body: {
    type: "split",
    direction: "right",
    size: 0.3,
    first: {
      type: "list",
      rows: tables.map((name) => ({ id: name, title: name })),
    },
    second: result
      ? {
          type: "table",
          columns: result.columns.map((col) => ({ title: col.type ? `${col.name} (${col.type})` : col.name })),
          rows: result.rows.map((row) => ({ cells: row.map(formatCell) })),
          empty: selected ? `${selected}에 행이 없어요.` : "행이 없어요.",
        }
      : { type: "message", text: "불러오기를 눌러 data/app.db를 확인하세요." },
  },
}));
```

- `{ path, write: true, create: true }`로 없는 데이터베이스 파일을 만들 수 있어요. `create`는 `write: true`와 함께만 쓸 수 있고, 부모 폴더가 이미 있어야 해요.
- `query(sql, params?, options?)`는 **정확히 하나의** SQL 문을 실행해요(뒤에 오는 주석, 공백, `;`는 괜찮아요). 위치 매개변수(`?`, `?1`)는 배열로, 이름 매개변수(`:a`, `@a`, `$a`, 앞 기호는 있어도 없어도 돼요)는 객체로 넘겨요.
- `exec(sql, options?)`는 여러 SQL 문이 든 스크립트를 실행하고 행을 돌려주지 않아요. 트랜잭션(`BEGIN` / `COMMIT` / `ROLLBACK`)은 같은 데이터베이스 핸들의 여러 호출에 걸쳐 이어져요.
- `±(2^53 - 1)` 밖의 정수는 `bigint`로, 그 안의 정수와 실수는 `number`(`Infinity`, `-Infinity` 포함)로, `BLOB`은 `Uint8Array`로 와요. 매개변수의 `true`/`false`는 `1`/`0`이 되고, 안전한 정수는 `INTEGER`, 나머지 숫자는 `REAL`로 들어가며, `bigint`는 64비트 안에 들어야 해요.
- 열린 데이터베이스마다 따로 스레드가 생겨요. 한 번에 8개까지 열 수 있고, 데이터베이스 하나당 16개까지 요청이 기다릴 수 있어요. 다 쓰면 `close()`로 닫으세요. 확장이 멈추면 Baton도 모두 닫아요.
- `query`는 `limit`(기본 1,000, 최대 20,000)개까지, 그리고 응답 크기가 약 4 MB에 이를 때까지만 행을 담고 더 남아 있으면 `more: true`를 돌려줘요(첫 행부터 너무 크면 `substr()`를 쓰세요). `RETURNING`이 있는 쓰기 문은 한도를 넘어도 끝까지 실행해요.
- `timeout`은 기본 30초(최대 10분)이고, `signal`(`AbortSignal`)로 실행 중인 쿼리를 바로 취소할 수 있어요. 시간 초과나 취소 뒤에도 연결은 계속 쓸 수 있어요.
- 안전을 위해 `ATTACH`, `DETACH`, `VACUUM INTO`, `load_extension`, `fts3_tokenizer`와 안전하지 않은 `PRAGMA`(`database_list`, `pragma_database_list` 포함)는 막혀 있어요. 일반 `VACUUM`과 안전한 메타데이터·세션 `PRAGMA`(`table_info`, `table_list`, `index_list`, `foreign_keys`, `journal_mode`, `integrity_check`, `user_version` 등)는 쓸 수 있어요.

### 폴더 밖의 데이터베이스

`baton.sqlite.pick()`을 쓰면 사용자가 컴퓨터 어디에 있는 데이터베이스 파일이든 고를 수 있어요. 사용자가 직접 고르는 파일이라 권한은 필요 없어요. 확장은 `id`와 파일 이름만 받고, 경로는 알 수 없어요. `id`는 Baton을 다시 시작해도 쓸 수 있으니, 저장해 두면 같은 파일을 다시 열 수 있어요.

```js
baton.commands.on("connect", async () => {
  const file = await baton.sqlite.pick({ write: true });
  if (!file) return;
  await baton.storage.set("last", file.id);
  const db = await baton.sqlite.open({ file: file.id, write: true });
  try {
    const { rows } = await db.query("SELECT count(*) FROM sqlite_master");
    await baton.ui.toast(`${file.name}: ${rows[0]?.[0]} objects`);
  } finally {
    await db.close();
  }
});
```

- `write: true` 없이 고른 파일은 읽을 수만 있어요. 쓰려면 `write: true`로 `pick`을 다시 부르세요.
- `{ write: true, create: true }`로 부르면 사용자가 새 파일 이름을 정할 수도 있어요.
- 파일이 없어졌거나, 이 확장에서 사용자가 최근에 고른 파일 100개 안에 없으면 `open`이 실패해요. 그때는 사용자가 다시 고르게 하세요.

## Git과 수정 기록

`git.read` 권한으로 Git을, `history.read` 권한으로 히스토리 탭의 기록을 읽어요. 둘 다 읽기만 해요.

```js
baton.commands.on("summary", async () => {
  const status = await baton.git.status(); // Git 저장소가 아니면 null이에요.
  if (!status) return;
  const [last] = await baton.git.log({ limit: 1 });
  if (!last) return;
  const changed = await baton.git.commitFiles(last.hash);
  console.log(status.branch, status.files.length, last.subject, changed.length);
  if (changed.length > 0) {
    const { before, after } = await baton.git.diff(changed[0].path, { commit: last.hash });
    console.log(before?.length, after?.length); // 그쪽에 파일이 없으면 null이에요.
  }
  for (const entry of await baton.history.list({ limit: 5 })) {
    console.log(new Date(entry.time).toISOString(), entry.kind, entry.path);
  }
});
```

- `time`은 둘 다 밀리초라서 `new Date(time)`으로 써요.
- `git.diff(path)`는 아직 스테이지에 올리지 않은 변경, `{ staged: true }`는 올린 변경, `{ commit }`은 그 커밋의 변경이에요.
- `git.diff`는 `.gitignore`로 뺀 파일과 1 MB가 넘는 파일을 보여주지 않아요.
- 스테이지에 올린 뒤에 또 고친 파일은 `status().files`에 두 번(`staged`가 `true`와 `false`) 나와요. 충돌한 파일의 `status`는 `U`예요.
- `git.log`는 연 폴더만이 아니라 저장소 전체의 커밋이에요.
- 수정 기록은 최근 200개까지 있고, 누가 고쳤는지는 알려주지 않아요.

## 지금 연 파일

`editor.active` 권한으로 앞에 보이는 파일의 `{ path, language }`를 알 수 있어요. 앞에 파일이 없으면 `null`이에요.

```js
baton.editor.onChange(() => baton.views.refresh("main"));
baton.views.provide("main", async () => {
  const file = await baton.editor.active();
  const text = file ? `${file.path} (${file.language ?? "일반 글"})` : "연 파일이 없어요.";
  return { body: { type: "message", text } };
});
```

## 편집기 칠하기

`baton.editor.decorate(id, 함수)`로 편집기에 보이는 파일의 글자 뒤를 칠해요. 들여쓰기, 색 코드, TODO처럼 눈에 띄게 할 곳이 있을 때 써요.

`extension.json`에 `decorations`를 적고 권한을 요청하세요. 열린 파일을 알아야 하니 `editor.active`가, 내용을 받아야 하니 `files.read`가 필요해요.

```json
{
  "id": "todo-marks",
  "name": "TODO 표시",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": { "editor.active": true, "files.read": ["**"] }
    },
    "decorations": [{ "id": "todo", "title": "TODO 표시" }]
  }
}
```

```js
baton.editor.decorate("todo", (file) => {
  /** @type {Decoration[]} */
  const found = [];
  file.text.split("\n").forEach((line, i) => {
    const start = line.indexOf("TODO");
    if (start >= 0) {
      found.push({ line: i + 1, start, end: start + 4, color: { light: "#ffb30055", dark: "#ffd54f33" } });
    }
  });
  return found;
});
```

- 칠할 수 있는 파일이 편집기에 처음 보일 때 확장이 시작해요. 화면이나 명령은 없어도 돼요.
- 파일이 보일 때와, 고치다가 잠깐 멈출 때마다 부르니 빨리 끝나게 만드세요. 돌려준 목록이 전에 칠한 것을 모두 대신해요.
- 줄은 1부터, 자리는 0부터 세요. 여러 줄은 줄마다 하나씩 적어요.
- 색은 `#rrggbb`나 `#rrggbbaa`예요. 글자와 선택한 부분이 보이도록 투명하게 하세요.
- 설정이 바뀌면 `baton.editor.refreshDecorations("todo")`로 다시 칠해요.
- 파일 하나에 `id`마다 20,000개까지 칠하고, 넘는 것은 빼요. 1 MB가 넘는 파일, 변경 비교 화면, `.env`처럼 [보호하는 파일](#파일-읽고-쓰기)에는 부르지 않아요.

들여쓰기를 단계마다 다른 색으로 칠하는 [`indent-rainbow`](examples/indent-rainbow) 예제도 있어요.

## 설정

사용자가 바꿀 수 있는 것을 `extension.json`의 `settings`에 적으세요. Baton이 확장 페이지에 보여주고 값을 저장해요. 권한은 필요 없어요.

```json
{
  "id": "todo-marks",
  "name": "TODO 표시",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "settings": [
      { "id": "color", "title": "색", "type": "color", "default": "#ffb300" },
      { "id": "words", "title": "찾을 말", "description": "쉼표로 나눠 적어요.", "type": "string", "default": "TODO, FIXME" },
      { "id": "limit", "title": "최대 개수", "type": "number", "default": 100, "min": 1, "max": 1000 }
    ]
  }
}
```

```js
const words = baton.settings.get("words").split(",").map((/** @type {string} */ word) => word.trim());
baton.settings.onChange(() => console.log("지금 색은", baton.settings.get("color")));
```

| `type` | 사용자가 보는 것 | 값 |
| --- | --- | --- |
| `boolean` | 스위치 | `true`나 `false` |
| `number` | 숫자 입력 칸. `min`과 `max`를 정할 수 있어요 | 숫자 |
| `string` | 글 입력 칸. `placeholder`를 정할 수 있어요 | 10,000자까지의 글 |
| `select` | `options`(`[{ "value": "a", "label": "A" }]`)에서 고르는 메뉴 | 고른 것의 `value` |
| `color` | 색 고르기 | `"#rrggbb"`. 기본값이 여덟 자리면 `"#rrggbbaa"` |

- 설정마다 `id`, `title`, `type`, `default`가 필요해요(`string`만 `default`를 빼도 돼요). `description`은 없어도 돼요. 50개까지예요.
- 값이 바뀌면 Baton이 보이는 [화면](#화면)과 [편집기 칠하기](#편집기-칠하기)를 저절로 다시 불러요. 값은 시작할 때 한 번이 아니라 그 함수 안에서 읽으세요.
- `baton.settings.set("color", "#00aaff")`로 명령 같은 코드에서도 바꿀 수 있어요. `null`이면 기본값으로 돌아가요.
- 업데이트로 설정이 바뀌어 저장한 값이 맞지 않으면 기본값을 써요.
- 값은 모든 폴더에서 같아요. 비밀번호에는 [`baton.secrets`](#웹-요청과-비밀번호)를 쓰세요.

## 저장하기

JSON으로 바꿀 수 있는 값을 이름으로 저장해요. 없는 이름을 읽으면 `null`이에요.

```js
baton.commands.on("count", async () => {
  // 열린 폴더마다 따로 저장돼요. 열린 폴더가 없으면 실패해요.
  const count = ((await baton.storage.workspace.get("count")) ?? 0) + 1;
  await baton.storage.workspace.set("count", count);
  // 모든 폴더에서 함께 써요.
  await baton.storage.set("lastFolder", baton.workspace.name);
  console.log(await baton.storage.keys());
});
```

- `get`, `set`, `delete`, `keys`가 있어요. 저장소 하나(공용, 또는 폴더 하나)에 모두 합쳐 5 MB까지예요.
- 값은 프로젝트 폴더가 아니라 Baton의 데이터 폴더에 있어요. 폴더별 값은 폴더의 경로로 찾으니, 폴더를 옮기면 새로 시작해요.
- 확장을 지워도 저장한 값은 남아 있어요.
- 암호화하지 않아요. 비밀번호나 토큰은 여기 말고 [`baton.secrets`](#비밀번호-보관하기)에 보관하세요.
- 읽고 고쳐서 다시 쓰는 사이에 오래 기다리지 마세요. 대화 상자의 답을 먼저 받고 나서 읽으세요. 그렇지 않으면 그사이에 바뀐 값을 덮어써요.

## 웹 요청과 비밀번호

`http` 권한에 요청을 보낼 주소를 적으면 브라우저와 같은 `fetch`를 쓸 수 있어요. 비밀번호와 토큰은 `secrets` 권한으로 Baton에 맡겨요.

```json
{
  "id": "my-issues",
  "name": "내 이슈",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": {
        "http": ["https://api.github.com"],
        "secrets": true
      }
    },
    "views": [{ "id": "issues", "title": "이슈", "icon": "list-checks" }],
    "commands": [{ "id": "login", "title": "GitHub 토큰 입력" }]
  }
}
```

- 주소는 `https://api.github.com`처럼 경로 없이, 끝에 `/`도 없이 적어요. `https://*.example.com`은 그 아래 이름 모두(`example.com`은 빼고),
  `http://localhost:*`는 모든 포트예요.
- 사용자가 주소를 직접 적는 확장이라면 `"ask"`를 넣으세요. 목록에 없는 주소로 처음 보낼 때마다 Baton이 사용자에게 물어봐요.
  정해진 주소로만 보내면 `"ask"` 없이 그 주소만 적으세요.
- 인터넷 주소로 허락받은 이름이 이 컴퓨터나 내부망을 가리키면 거절해요. Baton 자신의 포트에도 연결하지 못해요.

### 요청 보내기

```js
baton.commands.on("find", async () => {
  try {
    const url = new URL("https://api.github.com/search/repositories");
    url.searchParams.set("q", "language:rust");
    const response = await fetch(url, { headers: { Accept: "application/json" } });
    if (!response.ok) throw new Error(`서버가 ${response.status}(으)로 답했어요.`);
    const found = await response.json();
    await baton.ui.toast(`저장소 ${found.total_count}개를 찾았어요.`);
  } catch (error) {
    console.warn(error);
    await baton.ui.toast("찾지 못했어요. 이유는 기록에 있어요.", { tone: "danger" });
  }
});
```

- 404나 500 같은 답은 오류가 아니에요. `response.ok`나 `response.status`를 확인하세요. 허락받지 않았거나 연결하지 못하면 이유가 적힌 `TypeError`를 던져요.
- 본문은 글, `URLSearchParams`, `ArrayBuffer`, `Uint8Array` 같은 바이트 배열로 보내요. JSON은 `JSON.stringify`로 바꾸고 `Content-Type`을 직접 적으세요.
- 다른 주소로 넘기는 답(리디렉션)은 따라가요. 넘어간 주소도 허락받은 곳이어야 해요. `redirect: "manual"`이면 그 답을 그대로 받고, `"error"`면 오류가 나요.
- 한 번에 6개까지 보내고 나머지는 순서대로 기다려요. 몇 개를 부르든 직접 줄을 세우지 않아도 돼요.

### 취소하기와 시간 제한

`AbortController`로 취소하면 `fetch`가 곧바로 `AbortError`를 던져요. 새로 찾기 시작할 때 전의 요청을 취소하는 데 좋아요.

```js
let last = new AbortController();
baton.commands.on("search", async (text) => {
  last.abort();
  const { signal } = (last = new AbortController());
  try {
    const url = `https://api.github.com/search/issues?${new URLSearchParams({ q: String(text) })}`;
    const response = await fetch(url, { signal, timeout: 10_000 });
    return await response.json();
  } catch (error) {
    if (!signal.aborted) throw error; // 우리가 취소한 것이면 조용히 끝내요.
  }
});
```

- `timeout`은 표준에 없는, Baton이 더한 설정이에요. 밀리초로 적고 기본 30초, 최대 120초예요. 요청을 보낸 때부터 세요.
- `signal: AbortSignal.timeout(10_000)`도 쓸 수 있어요. 이때는 줄에서 기다리는 시간도 세고, `TimeoutError`를 던져요.

### 비밀번호 보관하기

사용자에게 토큰을 받을 때는 `baton.ui.input`이나 양식을 쓰지 말고 `baton.secrets.ask`를 쓰세요. 사용자가 Baton의 창에 입력하고, **값은 확장에 오지 않아요**.
요청 헤더에 `{{secret:이름}}`이라고 적으면 Baton이 보낼 때 값으로 바꿔요.

```js
const origin = "https://api.github.com";

baton.commands.on("login", async () => {
  const saved = await baton.secrets.ask({ name: "token", title: "GitHub 토큰", origin });
  if (saved) await baton.views.refresh("issues");
});

baton.views.provide("issues", async () => {
  if (!(await baton.secrets.has("token"))) {
    return { body: { type: "message", text: "GitHub 토큰이 필요해요.", button: { label: "토큰 입력", command: "login" } } };
  }
  const response = await fetch(`${origin}/issues`, { headers: { Authorization: "Bearer {{secret:token}}" } });
  if (!response.ok) return { body: { type: "message", text: `GitHub가 ${response.status}(으)로 답했어요.`, tone: "warn" } };
  /** @type {{ id: number, title: string }[]} */
  const issues = await response.json();
  return { body: { type: "list", rows: issues.map((issue) => ({ id: String(issue.id), title: issue.title })) } };
});
```

- `origin`은 그 비밀번호를 보낼 수 있는 단 하나의 주소예요. 정하지 않은 비밀번호는 `{{secret:이름}}`으로 쓸 수 없고, 다른 주소로 보내려고 하면 요청이 실패해요.
- `{{secret:이름}}`은 요청 헤더에서만 바뀌어요. 주소와 본문에서는 바뀌지 않아요.
- `ask`는 저장하면 `true`, 취소하면 `false`예요. `has(name)`, `delete(name)`, `keys()`도 있어요.
- 로그인하고 받은 토큰처럼 확장이 이미 아는 값은 `baton.secrets.set(name, value, { origin })`으로 보관하세요.
- 값을 읽는 `baton.secrets.get(name)`은 `secrets.read` 권한이 따로 필요해요. 값으로 서명을 계산하거나 [소켓](#서버에-직접-연결하기소켓)으로 로그인하는 것처럼 **꼭 필요할 때만** 요청하세요. 대부분은 `{{secret:이름}}`으로 충분해요.
- 비밀번호는 암호로 바꿔 저장하고, 그 열쇠는 운영체제의 키 저장소에 둬요. 키 저장소를 쓸 수 없으면 저장이 실패해요.
- 비밀번호를 `console.log`로 남기거나 `baton.storage`에 저장하지 마세요.

### 있는 것과 없는 것

- 있어요: `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal`, `URL`, `URLSearchParams`, `TextEncoder`, `TextDecoder`(UTF-8만), `atob`, `btoa`.
- 스트리밍이 없어요. 답은 모두 받은 뒤에 오고 `response.body`는 항상 `null`이에요. `text()`, `json()`, `bytes()`, `arrayBuffer()`로 읽으세요.
- TCP 연결이 필요하면 [소켓](#서버에-직접-연결하기소켓)을 쓰세요.
- `FormData`, `Blob`, `WebSocket`, `XMLHttpRequest`가 없어요. 쿠키도 보관하지 않아서, 필요하면 `response.headers.getSetCookie()`로 직접 읽어야 해요.
- `http`, `https` 같은 Node 모듈이 없어요. 이것을 쓰는 npm 패키지 대신 `fetch`를 쓰는 패키지를 고르세요.

## 서버에 직접 연결하기(소켓)

DB처럼 HTTP가 아닌 방식으로 말하는 서버에는 `baton.socket`으로 TCP 연결을 열어요. 주고받는 약속(규약)은 확장이 직접 구현해요.
`socket` 권한에 연결할 서버를 **`이름:포트`**로 적어요.

| 적는 값 | 뜻 |
| --- | --- |
| `db.example.com:5432` | 그 서버의 그 포트 |
| `*.example.com:5432` | 그 아래 이름 모두(`example.com`은 빼고) |
| `localhost:*` | 이 컴퓨터의 모든 포트 |
| `"ask"` | 사용자가 주소를 직접 적을 때. 목록에 없는 주소에 처음 연결할 때마다 Baton이 물어봐요 |

`http`에 허락받은 주소로 소켓을 열 수는 없고, 그 반대도 안 돼요. [웹 요청](#웹-요청과-비밀번호)처럼 인터넷 주소로 허락받은 이름이 이 컴퓨터나
내부망을 가리키면 거절하고, Baton 자신의 포트에는 연결하지 못해요. 소켓으로는 연결을 받을 수 없어요.
이 컴퓨터에서만 접속하는 웹 서버는 [로컬 웹 서버](#로컬-웹-서버)로 열어요.

### 한 줄 보내고 답 받기

`extension.json`:

```json
{
  "id": "send-line",
  "name": "한 줄 보내기",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js", "permissions": { "socket": ["localhost:7000"] } },
    "views": [{ "id": "main", "title": "한 줄 보내기", "icon": "plug" }]
  }
}
```

`main.js`:

```js
let answer = "아직 보내지 않았어요.";

/** 한 줄을 보내고 서버가 답한 첫 줄을 받아요. @param {string} line */
async function ask(line) {
  const socket = await baton.socket.connect({ host: "localhost", port: 7000, timeout: 5000 });
  // 답이 없으면 닫아요. 기다리던 read가 오류로 끝나요.
  const timer = setTimeout(() => socket.close(), 20_000);
  try {
    await socket.write(`${line}\n`);
    const decoder = new TextDecoder();
    let received = "";
    for await (const chunk of socket) {
      // 한 줄이 여러 번에 나뉘어 올 수 있어요. stream: true는 잘린 글자를 다음 조각과 이어 줘요.
      received += decoder.decode(chunk, { stream: true });
      const end = received.indexOf("\n");
      if (end >= 0) return received.slice(0, end);
    }
    throw new Error("답을 다 받기 전에 서버가 연결을 끊었어요.");
  } finally {
    clearTimeout(timer);
    socket.close();
  }
}

baton.views.provide("main", () => ({
  body: {
    type: "split",
    first: {
      type: "form",
      fields: [{ type: "text", id: "line", label: "보낼 글" }],
      buttons: [{ label: "보내기", command: "send", primary: true }],
      submit: { command: "send" },
    },
    second: { type: "message", text: answer },
  },
}));

baton.commands.on("send", async (args, { values }) => {
  answer = await ask(String(values.line ?? ""));
  await baton.views.refresh("main");
});
```

터미널에서 `nc -l 7000`(macOS)을 켜 두고 **보내기**를 누른 뒤, 그 터미널에 답을 한 줄 적어 보세요.

### 보내고 받기

| 부르는 것 | 하는 일 |
| --- | --- |
| `await socket.write(data)` | 글(UTF-8), `ArrayBuffer`, `Uint8Array` 등을 보내요. 부른 순서대로 보내고, 부를 때 복사하니 바로 고쳐도 돼요. |
| `await socket.read()` | 도착한 것을 `Uint8Array`로 받아요. 상대가 보내기를 끝냈으면 `null`이에요. 한 번에 하나만 부를 수 있어요. |
| `for await (const chunk of socket)` | 끝날 때까지 읽어요. `break`, `return`, 오류로 중간에 나가면 소켓을 닫아요. |
| `await socket.end()` | 더 보내지 않는다고 알려요. 받기는 계속할 수 있어요. |
| `socket.close()` | 닫아요. 기다리던 `read`와 `write`는 `소켓이 닫혔어요.` 오류로 끝나요. 여러 번 불러도 돼요. |
| `socket.closed` | `close`를 불렀으면 `true`예요. |

- `read`를 부를 때만 받아요. 확장이 느려도 데이터가 확장에 쌓이지 않아요.
- `write`가 한 번 실패하면 그 뒤의 `write`도 모두 실패해요. 중간이 빠진 채 이어 보내지 않으려는 것이니 새로 연결하세요.
- 연결을 취소하려면 `connect({ host, port, signal })`에 `AbortController`의 신호를 넘기세요. `signal`은 연결하는 동안에만 동작해요.
  연결한 뒤에 그만두려면 `close`를 부르세요.

### 정해진 바이트만큼 읽기

`read`는 **지금 도착한 만큼** 줘요. 보낸 쪽이 한 번에 보낸 것이 나뉘어 오거나, 여러 번 보낸 것이 붙어 올 수 있어요. 대부분의 규약은
"4바이트 길이, 그다음 그 길이의 내용"처럼 정해진 만큼 읽어야 하니 이런 함수를 만들어 쓰세요.

```js
/** 정확히 `length`바이트씩 읽는 함수를 만들어요. 더 받은 것은 다음에 써요. @param {Socket} socket */
function exactReader(socket) {
  /** @type {Uint8Array} */
  let rest = new Uint8Array(0);
  /** @param {number} length */
  return async (length) => {
    const out = new Uint8Array(length);
    let filled = 0;
    while (filled < length) {
      if (rest.length === 0) {
        const chunk = await socket.read();
        if (chunk === null) throw new Error("다 받기 전에 연결이 끊겼어요.");
        rest = chunk;
      }
      const part = rest.subarray(0, length - filled);
      out.set(part, filled);
      filled += part.length;
      rest = rest.subarray(part.length);
    }
    return out;
  };
}

/** 앞의 4바이트에 내용의 길이를 적어 보내는 서버라면 이렇게 읽어요. */
async function readMessage() {
  const socket = await baton.socket.connect({ host: "localhost", port: 7000 });
  try {
    const read = exactReader(socket);
    const length = new DataView((await read(4)).buffer).getUint32(0);
    // 서버가 보낸 길이를 그대로 믿지 마세요. 메모리 한도를 넘으면 확장이 멈춰요.
    if (length > 1_000_000) throw new Error("답이 너무 커요.");
    return new TextDecoder().decode(await read(length));
  } finally {
    socket.close();
  }
}
```

### 암호화(TLS)

처음부터 암호화하는 서버에는 `tls: true`로 연결해요. 인증서는 운영체제의 기준으로 확인해요.

| `tls` 설정 | 뜻 |
| --- | --- |
| `servername` | 인증서에서 확인할 이름이에요. 기본값은 `host`예요. |
| `ca` | PEM 글이나 `baton.socket.pickPem()`으로 고른 `{ file: id }`예요. 이 인증 기관이 발급한 인증서나, 여기 넣은 것과 똑같은 인증서만 믿어요. 직접 만든 인증서를 쓰는 서버에 써요. |
| `cert` | 클라이언트의 인증서(중간 인증서 포함)예요. PEM 글이나 `{ file: id }`로 넣어요. `key`와 함께 넣어야 해요. |
| `key` | 클라이언트의 비밀 키(암호로 잠기지 않은 PEM: PKCS#8, PKCS#1, SEC1)예요. 글이나 `{ file: id }`로 넣어요. `cert`와 같은 파일에 있어도 돼요. `cert`와 함께 넣어야 해요. |
| `alpn` | 핸드셰이크에서 제안할 응용 프로토콜(ALPN) 목록이에요(예: `["tds/8.0"]`). 최대 8개, 각 1~255바이트 ASCII예요. |
| `verify` | `false`면 인증서를 확인하지 않아요. 기본값은 `true`예요. |

`ca`, `cert`, `key`의 글이나 파일은 각각 최대 100 KB까지예요. 비밀번호로 잠긴 비밀 키는 지원하지 않아요. 사용자에게 비밀번호를 푼 사본을 저장하도록 안내하세요(`openssl pkey -in key.pem -out new.pem`).

**`verify: false`는 쓰지 마세요.** 암호화는 하지만 상대가 누구인지 확인하지 않아서, 중간에서 가로채는 사람이 서버인 척하고 비밀번호와 데이터를
모두 볼 수 있어요. 직접 만든 인증서를 쓰는 서버라면 사용자에게 그 인증서(PEM)를 받아 `ca`에 넣으세요.
이때도 만료일과 이름은 확인해요. 연결하는 주소가 인증서의 이름(`subjectAltName`)에 없으면, 있는 이름을 `servername`에 적으세요.

#### 클라이언트 인증서(mTLS)와 `pickPem`

열린 폴더의 비밀 키나 `.pem`·`.key` 파일은 `files.read`로 읽을 수 없어요. 대신 `baton.socket.pickPem()`을 부르면(`socket` 권한 필요) 사용자가 컴퓨터 어디에서나 PEM 파일을 고를 수 있어요.
Baton이 파일을 확인하고 기억한 뒤(확장마다 최근 100개, 다시 열어도 유지) `{ id, name }`만 돌려줘요. 확장은 파일 경로도 내용도 볼 수 없어요. 돌려받은 `id`를 `ca`, `cert`, `key`에 `{ file: id }`로 넘기세요. 인증서와 비밀 키가 한 파일에 들어 있으면 한 번만 골라 `cert`와 `key` 양쪽에 같은 `{ file: id }`를 넘기면 돼요.

```js
/** 사용자에게 클라이언트 인증서와 비밀 키를 고르게 한 뒤 mTLS로 연결해요. */
async function connectMtls() {
  const cert = await baton.socket.pickPem();
  const key = await baton.socket.pickPem();
  if (!cert || !key) return null;
  // cert.id와 key.id는 baton.storage에 저장해 두면 다시 열어도 쓸 수 있어요.
  return baton.socket.connect({
    host: "db.example.com",
    port: 5432,
    tls: { cert: { file: cert.id }, key: { file: key.id } },
  });
}
```

#### 열린 연결에서 암호화 시작하기

PostgreSQL, MySQL, SMTP처럼 평문으로 시작해 암호화로 바꾸는 규약은 `startTls`를 써요. `tls`와 같은 설정을 받고, SQL Server용 `wrap: "tds"`도 쓸 수 있어요.
읽거나 보내는 중에는 부를 수 없고, 끝날 때까지 `read`와 `write`도 부를 수 없어요.

```js
/** PostgreSQL에 연결해 암호화로 바꿔요. */
async function connectPostgres() {
  const socket = await baton.socket.connect({ host: "db.example.com", port: 5432 });
  try {
    // SSLRequest: 길이 8과 코드 80877103이에요. 서버는 지원하면 "S" 한 글자(1바이트)로 답해요.
    await socket.write(new Uint8Array([0, 0, 0, 8, 4, 210, 22, 47]));
    const reply = await socket.read();
    if (reply?.length !== 1 || reply[0] !== "S".charCodeAt(0)) throw new Error("서버가 암호화를 지원하지 않아요.");
    await socket.startTls();
    return socket; // 여기부터 암호화돼요. 다 쓰면 close하세요.
  } catch (error) {
    socket.close();
    throw error;
  }
}
```

#### SQL Server(TDS)

- **TDS 7.x**: 평문 소켓으로 연결한 뒤 전체 암호화(`ENCRYPT_ON`)를 요청하는 `PRELOGIN` 패킷을 보내고, 서버의 `PRELOGIN` 응답을 읽은 다음 `await socket.startTls({ wrap: "tds" })`를 부르세요. Baton이 TLS 1.2 핸드셰이크를 TDS 패킷(`0x12`)으로 감싸 주고받은 뒤 핸드셰이크가 끝나면 일반 TLS로 전환해요. 그 뒤부터는 `LOGIN7`과 일반 TDS 패킷을 그대로 주고받으면 돼요. 로그인 패킷만 암호화하는 방식은 지원하지 않으니 항상 전체 암호화(`ENCRYPT_ON`)를 요청하세요.
- **TDS 8.0(strict 암호화)**: 평문 `PRELOGIN`이나 `wrap` 없이 처음부터 `alpn: ["tds/8.0"]`을 넣어 `baton.socket.connect`로 TLS 연결을 열어요.

```js
/** SQL Server에 TDS 7.x(`wrap: "tds"`) 또는 TDS 8.0 strict 모드(`alpn`)로 연결해요. @param {boolean} strict */
async function connectSqlServer(strict) {
  if (strict) {
    return baton.socket.connect({ host: "db.example.com", port: 1433, tls: { alpn: ["tds/8.0"] } });
  }
  const socket = await baton.socket.connect({ host: "db.example.com", port: 1433 });
  try {
    // ENCRYPT_ON을 요청하는 TDS PRELOGIN 패킷을 보내고 서버의 PRELOGIN 응답을 읽어요.
    await socket.write(buildPreloginPacket());
    const reply = await socket.read();
    if (!reply) throw new Error("PRELOGIN 중에 서버가 연결을 닫았어요.");
    await socket.startTls({ wrap: "tds" });
    // 여기부터 일반 TLS 1.2예요: LOGIN7과 일반 TDS 패킷을 보내요.
    await socket.write(buildLogin7Packet());
    return socket;
  } catch (error) {
    socket.close();
    throw error;
  }
}

function buildPreloginPacket() { return new Uint8Array(0); }
function buildLogin7Packet() { return new Uint8Array(0); }
```

### 다 쓰면 닫기

- 소켓은 [앱 연결](#이-컴퓨터의-앱과-연결하기)과 합쳐 확장마다 16개까지예요. 상대가 연결을 끝냈거나 오류가 났어도 `close`를 불러야 자리가 나요. 예제처럼 `finally`에서 닫으세요.
- 확장이 멈추면(끄기, 업데이트, 다시 불러오기, Baton 닫기) 모두 닫혀요.

### 비밀번호로 로그인하기

`{{secret:이름}}`은 HTTP 요청의 헤더에서만 바뀌어요. 소켓으로 로그인하려면 확장이 값을 직접 읽어 보내거나 계산해야 하므로 `secrets`와 함께
[`secrets.read`](#비밀번호-보관하기) 권한이 필요해요. 사용자에게 받을 때는 `baton.secrets.ask`를 쓰고, 값은 로그인할 때만 읽으세요.
암호화하지 않은 연결로는 비밀번호를 보내지 마세요.

### npm 패키지

Node의 `net`, `tls`를 쓰는 패키지는 그대로 동작하지 않아요. 연결을 바꿔 끼울 수 있거나 규약만 다루는 순수 JavaScript 패키지를 고르고,
연결하는 부분은 `baton.socket`으로 만드세요.

### 이름으로 서버 찾기(SRV와 TXT)

MongoDB Atlas(`mongodb+srv://`)처럼 서버 목록과 연결 옵션을 DNS SRV·TXT 레코드로 알려 주는 서비스는 `baton.socket`으로 연결하기 전에 `baton.dns.resolveSrv`와 `baton.dns.resolveTxt`로 조회할 수 있어요.

```js
/** `mongodb+srv` 호스트를 서버 목록과 TXT 옵션으로 풀어요. @param {string} host */
async function resolveMongoSrv(host) {
  const [srv, txt] = await Promise.all([
    baton.dns.resolveSrv(`_mongodb._tcp.${host}`),
    baton.dns.resolveTxt(host),
  ]);
  const servers = srv.map(({ name, port }) => ({ host: name, port }));
  const options = new URLSearchParams();
  for (const pieces of txt) {
    for (const [key, value] of new URLSearchParams(pieces.join(""))) {
      options.append(key, value);
    }
  }
  return { servers, options };
}
```

- `resolveSrv`는 `priority`, 그다음 `name` 순으로 정렬해 돌려줘요. 호스트 이름은 소문자이고 끝의 점(`.`)은 빼며, 루트(`.`) 대상은 제외해요. `resolveTxt`는 Node.js처럼 레코드 하나를 조각 배열로 돌려주니 `pieces.join("")`으로 이어 쓰세요. 해당 레코드가 없거나(이름이 없는 경우도 포함) 비어 있으면 `[]`를 돌려줘요.
- 둘 다 선택 인자로 `{ timeout, signal }`을 받아요. `timeout`은 밀리초 단위예요(기본 10,000, 최대 60,000). `signal`에는 `AbortSignal`을 넘겨 취소할 수 있어요.
- **권한**: DNS 조회는 따로 권한을 추가하지 않고 기존 `socket` 권한을 써요. 앞쪽의 `_` 라벨(예: `_mongodb._tcp.`, `_dmarc.`)은 떼고 나머지 호스트 이름으로 검사하며, 그 이름은 두 단계 이상의 일반 도메인 이름이어야 해요(IP 주소는 안 돼요). `socket` 권한에 포트와 상관없이 그 호스트가 맞는 패턴(예: `cluster0.abcde.mongodb.net:27017`, `*.abcde.mongodb.net:*`)이 있거나, `"ask"`가 들어 있어 사용자가 허락하면 조회할 수 있어요.
- **SRV 대상 서버에 연결하기**: SRV 조회가 허락되었고 호스트 이름이 세 단계 이상이면, 그 상위 도메인 아래에 있는 반환 `target:port`(예: `cluster0.abcde.mongodb.net`의 경우 `*.abcde.mongodb.net`)는 확장이 멈출 때까지 다시 묻지 않고 `baton.socket.connect`로 연결할 수 있어요(조회당 최대 32개, 실행당 최대 256개). 단, 공인 주소일 때만 해당해요. 대상이 이 컴퓨터나 내부망을 가리키면 `"ask"`가 있을 때 다시 묻거나 거절해요.

## 로컬 웹 서버

`baton.server`로 **이 컴퓨터에서만** 접속하는 웹 서버를 열어요. 만든 사이트를 미리 보거나, 가짜 API를 두거나, 로그인 뒤 돌아올 주소를
만들 때 써요. `server: true` 권한이 필요하고, 폴더의 파일을 보여주려면 `files.read`도 필요해요.

### 폴더 보여주기

`dist` 폴더를 보여주는 서버를 버튼으로 열고 닫아요.

```json
{
  "id": "site-preview",
  "name": "사이트 미리 보기",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": { "server": true, "files.read": ["dist/**"] }
    },
    "views": [{ "id": "site", "title": "미리 보기", "icon": "globe" }]
  }
}
```

```js
/** @type {Server | null} */
let server = null;

baton.views.provide("site", () => {
  if (!server) {
    const button = { label: "시작", command: "start" };
    return { body: { type: "message", text: "dist 폴더를 보여줄 서버를 열어요.", button } };
  }
  return {
    toolbar: [{ label: "멈추기", icon: "square", command: "stop" }],
    body: { type: "message", text: server.url, button: { label: "브라우저에서 열기", command: "open" } },
  };
});

baton.commands.on("start", async () => {
  if (server) return;
  server = await baton.server.start({ files: { dir: "dist", fallback: "index.html" } });
  await baton.views.refresh("site");
});
baton.commands.on("stop", async () => {
  await server?.close();
  server = null;
  await baton.views.refresh("site");
});
baton.commands.on("open", () => server && baton.ui.openUrl(server.url));
```

- `files`는 `{ dir, fallback }`이고, `fallback`이 없으면 `"dist"`처럼 글로 적어도 돼요. 폴더 전체는 `""`예요. `"./dist"`나 `"dist/"`처럼 적으면 오류예요.
- 아직 없는 폴더도 돼요. 나중에 생기면 그때부터 보여요.
- 폴더 주소는 그 안의 `index.html`을 보내요. 폴더의 목록은 보여주지 않아요.
- 파일은 Baton이 바로 보내서 크기 제한이 없고 확장이 바쁘지 않아요.
- 파일은 **서버를 연 때의 폴더**에서 찾아요. 다른 폴더를 열어도 서버는 그대로예요.

### 직접 답하기: `fetch`

`fetch`는 웹 표준 `Request`를 받아 `Response`를 돌려줘요. `null`은 "내 것이 아님"이에요.

```js
/** @type {Server | null} */
let api = null;
const todos = [{ id: 1, title: "우유 사기" }];

baton.commands.on("startApi", async () => {
  if (api) return;
  api = await baton.server.start({
    port: 4000,
    files: { dir: "public", fallback: "index.html" },
    async fetch(request) {
      const { pathname } = new URL(request.url);
      if (pathname !== "/api/todos") return null;
      if (request.method === "POST") {
        const { title } = await request.json();
        todos.push({ id: todos.length + 1, title: String(title) });
        return Response.json(todos, { status: 201 });
      }
      return Response.json(todos);
    },
  });
  await baton.ui.toast(`${api.url}에서 기다려요.`);
});
```

요청은 이 순서로 답해요.

1. `GET`과 `HEAD`는 **파일**을 먼저 찾아요.
2. 파일이 없거나 다른 메서드면 **`fetch`**를 불러요.
3. `fetch`가 `null`이거나 없으면, `Accept`에 `text/html`이 있는 `GET`, `HEAD`에는 **`fallback`** 파일을 보내요. 주소를 화면에서 나누는 앱(SPA)에 써요.
4. 그래도 없으면 **404**예요.

`fetch`가 오류를 던지거나 `Response`도 `null`도 아닌 것을 돌려주면 상대는 500을 받고, 오류는 [기록](#기록과-오류)에 남아요.
`Response`는 한 번만 보낼 수 있으니 요청마다 새로 만드세요.

- **가짜 API**: `localhost:5173` 같은 다른 포트의 개발 서버에서 부르면 브라우저가 CORS를 확인해요. Baton은 헤더를 더하지 않으니
  `Access-Control-Allow-Origin`을 직접 넣고, `OPTIONS` 요청에도 답하세요.
- **로그인 뒤 돌아오는 주소(OAuth)**: 포트를 정해 `http://127.0.0.1:4000/callback`처럼 서비스에 등록해요. `fetch`에서 주소의 `code`를 읽되,
  보낼 때 넣은 `state`와 같은지 꼭 확인하세요. 브라우저가 `GET`으로 돌아오는 방식만 돼요.

### 포트

`port`가 없으면 비어 있는 포트를 써요. 열 때마다 달라질 수 있으니 주소는 `server.url`에서 읽으세요. 다른 곳에 주소를 적어 두어야 할 때만
1024~65535 가운데 하나를 정하세요. 이미 쓰는 포트면 `start`가 오류를 던져요.

### 거절하는 것

- **다른 기기**: `127.0.0.1`에서만 열려서 같은 와이파이의 휴대폰에서는 접속할 수 없어요.
- **다른 사이트**: `Host`가 `127.0.0.1:포트`나 `localhost:포트`가 아니면 거절해요. `Origin`이 `localhost`나 `127.0.0.1`이 아닌 요청도 거절해요.
  `Origin`이 없는 `curl` 같은 요청과, 링크를 눌러 새 화면으로 여는 것은 받아요.
- **보면 안 되는 파일**: `files.read` 권한 밖의 파일과 `.env*`처럼 [항상 막는 파일](#항상-지키는-것)은 없는 파일과 똑같이 404예요.

브라우저는 쿠키를 포트별로 나누지 않아요. 그래서 `fetch`가 받는 `Cookie`에 이 컴퓨터의 다른 개발 서버가 둔 쿠키가 섞여 올 수 있어요.
자기 것만 읽고, 자기 쿠키에는 겹치지 않는 이름을 쓰세요.

### 다 쓰면 닫기

- 서버는 확장마다 4개까지예요. `close`를 부르면 자리가 나요. 확장이 멈추면 모두 닫혀요.
- 열린 서버는 확장 페이지에 보여요.
- 요청의 본문과 답의 본문은 5 MB까지이고, `fetch`는 30초 안에 답해야 해요(넘으면 504). 한 번에 32개까지 답하고 나머지는 기다려요.
- 웹소켓과 스트리밍은 아직 없어요.

## 이 컴퓨터의 앱과 연결하기

`baton.ipc.connect("discord")`는 이 컴퓨터에 켜 둔 앱과 연결해요. `extension.json`의 `ipc` 권한에 앱의 이름을 적어야 해요.

- **Baton이 아는 앱만** 돼요. 지금은 `"discord"`뿐이에요. 주소나 파일 경로는 적을 수 없고, 어디로 연결할지는 Baton이 정해요.
- Docker처럼 연결하면 프로그램을 실행할 수 있게 되는 것에는 앞으로도 연결하지 않아요.
- 받는 것은 [소켓](#보내고-받기)과 같이 `read`, `write`, `for await`, `end`, `close`, `closed`로 써요. `startTls`는 없어요. 주고받는 약속(규약)은 확장이 직접 구현해요.
- 앱이 꺼져 있으면 `connect`가 오류를 던져요.
- Windows에서는 `end`를 불러도 상대가 끝을 알지 못해요. 끝낼 때는 `close`를 부르세요.
- 소켓과 합쳐 확장마다 16개까지고, 확장이 멈추면 모두 닫혀요.

### 예제: Discord 활동 표시

먼저 [Discord 개발자 사이트](https://discord.com/developers/applications)에서 애플리케이션을 만들고, 그 **Application ID**를 `CLIENT_ID`에 적으세요.
비밀이 아니라서 코드에 적어도 돼요. Discord의 RPC 문서에는 승인받지 않은 애플리케이션을 쓸 수 있는 사람에 대한 제한(테스터 목록)이 있으니,
다른 사람에게 나눠 주기 전에 확인하세요. 로그인이나 승인이 필요한 일은 Discord가 자기 창에서 사용자에게 따로 물어봐요.

Discord와는 **프레임** 단위로 주고받아요. 종류(`op`, 부호 없는 32비트, 리틀 엔디언), 본문의 바이트 수(같은 형식), UTF-8로 적은 JSON 순서예요.

| `op` | 뜻 |
| --- | --- |
| 0 | 인사 `{ v: 1, client_id }`. 연결하면 먼저 보내요. 답으로 `READY` 사건이 와요 |
| 1 | 명령과 답 |
| 2 | 닫기 |
| 3 / 4 | ping과 pong. ping이 오면 같은 본문으로 pong을 보내요 |

`read` 한 번에 프레임의 일부만 오거나 여러 개가 붙어 올 수 있어요. 길이는 글자 수가 아니라 바이트 수이고, 받은 길이는 그대로 믿지 말고 한도를 두세요.

```json
{
  "id": "discord-activity",
  "name": "Discord 활동 표시",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js", "permissions": { "ipc": ["discord"], "editor.active": true, "background": true } },
    "views": [{ "id": "main", "title": "Discord", "icon": "message-square" }]
  }
}
```

```js
const CLIENT_ID = "123456789012345678"; // 내 애플리케이션의 Application ID
// SET_ACTIVITY는 활동을 보이는 프로그램의 번호를 받아요. 확장은 Baton의 번호를 알 수 없어서 임의의 숫자를 적어요.
const PID = 1;
const OP = { hello: 0, frame: 1, close: 2, ping: 3, pong: 4 };
const MAX_BODY = 64 * 1024; // 이보다 긴 답은 받지 않아요.
const started = Math.floor(Date.now() / 1000); // 초 단위

// 둘 다 사용자가 켜기 전까지 꺼 둬요.
let share = false;
let showFile = false;
/** @type {string | null} */
let fileName = null;
/** @type {IpcConnection | null} */
let discord = null;
let ready = false;
let running = false;
let scheduled = false;
let lastSent = 0;
let nonce = 0;

/** @param {number} op @param {Uint8Array} body */
function frame(op, body) {
  const bytes = new Uint8Array(8 + body.length);
  const header = new DataView(bytes.buffer);
  header.setUint32(0, op, true);
  header.setUint32(4, body.length, true);
  bytes.set(body, 8);
  return bytes;
}

/** 조각난 것은 모으고, 붙어 온 것은 나눠요. @param {IpcConnection} app */
async function* frames(app) {
  let rest = new Uint8Array(0);
  for await (const chunk of app) {
    const joined = new Uint8Array(rest.length + chunk.length);
    joined.set(rest);
    joined.set(chunk, rest.length);
    rest = joined;
    while (rest.length >= 8) {
      const header = new DataView(rest.buffer, rest.byteOffset);
      const length = header.getUint32(4, true);
      if (length > MAX_BODY) throw new Error("Discord의 답이 너무 커요.");
      if (rest.length < 8 + length) break;
      yield { op: header.getUint32(0, true), body: rest.subarray(8, 8 + length) };
      rest = rest.subarray(8 + length);
    }
  }
}

/** @param {IpcConnection} app @param {number} op @param {object} message */
const send = (app, op, message) => app.write(frame(op, new TextEncoder().encode(JSON.stringify(message))));

/** `activity` 없이 보내면 활동을 지워요. @param {IpcConnection} app @param {object} [activity] */
const setActivity = (app, activity) =>
  send(app, OP.frame, { cmd: "SET_ACTIVITY", args: { pid: PID, activity }, nonce: String(++nonce) });

// 파일을 빠르게 넘겨도 5초에 한 번만, 보낼 때의 값으로 보내요.
function update() {
  if (scheduled) return;
  scheduled = true;
  setTimeout(() => {
    scheduled = false;
    if (!share || !ready || !discord) return;
    lastSent = Date.now();
    const state = showFile && fileName ? fileName.slice(0, 100) : undefined;
    const activity = { details: "Baton에서 작업 중", state, timestamps: { start: started } };
    setActivity(discord, activity).catch((error) => console.warn(error));
  }, Math.max(0, lastSent + 5000 - Date.now()));
}

// 켜 둔 동안 연결을 지켜요.
async function run() {
  if (running) return;
  running = true;
  while (share) {
    /** @type {IpcConnection | null} */
    let app = null;
    try {
      app = await baton.ipc.connect("discord", { timeout: 5000 });
      if (!share) break; // 연결하는 동안 껐어요.
      discord = app;
      await send(app, OP.hello, { v: 1, client_id: CLIENT_ID });
      for await (const { op, body } of frames(app)) {
        if (op === OP.ping) await app.write(frame(OP.pong, body));
        if (op === OP.close) {
          console.warn("Discord가 닫았어요:", new TextDecoder().decode(body));
          break;
        }
        if (op !== OP.frame) continue;
        const { evt, data } = JSON.parse(new TextDecoder().decode(body));
        if (evt === "READY") {
          ready = true;
          update();
        } else if (evt === "ERROR") {
          console.warn("Discord:", data?.message);
        }
      }
    } catch (error) {
      if (share) console.log(String(error)); // Discord가 꺼져 있을 때도 여기로 와요.
    } finally {
      ready = false;
      discord = null;
      app?.close();
    }
    // Discord를 나중에 켜거나 껐다 켜도 다시 연결해요. 쉬지 않고 시도하면 안 돼요.
    if (share) await new Promise((resolve) => setTimeout(() => resolve(null), 15_000));
  }
  running = false;
}

/** @param {ActiveFile | null} file */
const nameOf = (file) => file?.path.split("/").pop() ?? null;

baton.editor.onChange((file) => {
  fileName = nameOf(file);
  update();
});

const loaded = (async () => {
  share = (await baton.storage.get("share")) === true;
  showFile = (await baton.storage.get("showFile")) === true;
  fileName = nameOf(await baton.editor.active().catch(() => null));
  run();
})();

baton.views.provide("main", async () => {
  await loaded;
  const change = { command: "choose" };
  return {
    body: {
      type: "form",
      fields: [
        { type: "note", text: "켜면 Discord의 다른 사람에게 활동이 보여요. 파일 이름을 켜면 이름도 보여요." },
        { type: "check", id: "share", label: "Discord에 활동 표시", value: share, change },
        { type: "check", id: "showFile", label: "지금 연 파일의 이름도 보여주기", value: showFile, change },
      ],
    },
  };
});

baton.commands.on("choose", async (args, { values }) => {
  share = values.share === true;
  showFile = values.showFile === true;
  await baton.storage.set("share", share);
  await baton.storage.set("showFile", showFile);
  if (share) {
    run();
    update();
  } else if (discord) {
    // 활동을 지우고 닫아요.
    const app = discord;
    if (ready) await setActivity(app).catch((error) => console.warn(error));
    app.close();
  }
});
```

- `background` 권한이 있어서 Baton을 켜면 [저절로 시작해요](#화면이-닫혀-있어도-동작하기). 한 번 켜 두면 화면을 열지 않아도 활동이 보여요.
  이 권한을 허락하지 않으면 Baton을 켠 뒤 화면을 한 번 열어야 해요.
- 파일 이름에도 알리고 싶지 않은 것이 담길 수 있어요. 예제처럼 사용자가 직접 켜게 하세요.

## 알림과 대화 상자

모두 앞에 확장 이름이 붙어요. 대화 상자는 열린 폴더가 있을 때만 쓸 수 있어요.

```js
baton.commands.on("rename", async () => {
  const name = await baton.ui.input({ title: "새 이름", value: "지금 이름", placeholder: "이름" });
  if (!name) return; // 취소하면 null, 비워 두고 확인하면 ""예요.
  const yes = await baton.ui.confirm({
    title: `"${name}"(으)로 바꿀까요?`,
    text: "되돌릴 수 없어요.",
    ok: "바꾸기",
    danger: true,
  });
  if (yes) await baton.ui.toast("이름을 바꿨어요.", { tone: "ok" });
});
```

알림의 `tone`은 `ok`, `warn`, `danger`일 때만 모양이 달라요.

`baton.ui.openUrl(url)`은 `http`, `https` 주소를 기본 브라우저로 열어요. 권한은 필요 없어요. 이 확장이 [연 서버](#로컬-웹-서버)는 바로 열고,
다른 주소는 내용을 실어 보낼 수 있어서 Baton이 주소를 보여주며 **매번** 물어봐요. 열면 `true`, 취소하면 `false`예요.

## 파일 열기

행의 `open: { path, line }`이 가장 쉬워요. 코드에서는 이렇게 열어요. 경로는 열린 폴더부터 적고, 줄은 1부터 세요.

```js
baton.commands.on("openReadme", async () => {
  try {
    await baton.editor.open("README.md", { line: 1 });
  } catch (error) {
    await baton.ui.toast("README.md가 없어요.", { tone: "warn" });
  }
});
```

파일을 여는 데에는 권한이 필요 없어요. 내용을 읽으려면 [`files.read` 권한](#파일-읽고-쓰기)이 있어야 해요.

## 폴더가 바뀔 때

`baton.workspace.name`은 열린 폴더의 이름이고, 없으면 `null`이에요. 전체 경로는 알려주지 않아요.
폴더가 바뀌면 `baton.storage.workspace`도 새 폴더의 것이 되고, 보이는 화면은 Baton이 다시 물어봐요. 그래서 화면 함수에서 매번 저장소를
읽으면 따로 할 일이 없어요. 변수에 폴더별 값을 두었다면 `onChange`에서 비우세요.

```js
/** @type {string[] | null} */
let cache = null;
const stop = baton.workspace.onChange((name) => {
  cache = null;
  console.log("폴더가 바뀌었어요:", name);
});
// stop()을 부르면 더는 알리지 않아요.
```

## Baton의 언어

`baton.language`는 Baton이 보여주는 언어예요(`"ko"`, `"pt-BR"` 같은 BCP 47 표기). 언어 팩을 쓰지 않으면 `"en"`이에요. 언어를 바꾸면
Baton이 다시 시작하니, 처음 한 번만 보면 돼요. 확장의 글자를 이 언어로 보여주세요. `extension.json`의 이름과 설명은 바뀌지 않아요.

```js
const texts = {
  en: { empty: "Nothing here yet" },
  ko: { empty: "아직 아무것도 없어요" },
};
const text = baton.language.startsWith("ko") ? texts.ko : texts.en;
baton.views.provide("main", () => ({ body: { type: "message", text: text.empty } }));
```

## 기록과 오류

**확장** 탭에서 확장을 누르면 나오는 페이지의 **기록**에 `console.log`, `warn`, `error`와 오류가 나와요. 마지막 200개까지고 하나에 4,000자까지예요.
**복사**로 모두 복사할 수 있어요. 다시 불러와도 남아 있고, Baton을 닫으면 사라져요.

| 어디서 생긴 오류 | 보이는 곳 |
| --- | --- |
| `main.js`를 실행하다가 | 화면에 이유와 **다시 시작**, 그리고 기록 |
| 화면 함수에서 | 그 화면에 이유(전에 보이던 내용은 그대로 둬요), 그리고 기록 |
| 화면 함수가 돌려준 값의 형식이 틀려서 | 그 화면에 이유, 그리고 기록 |
| 버튼, 행, 팔레트로 실행한 명령에서 | 알림, 그리고 기록 |
| 타이머나 `await`하지 않은 약속에서 | 기록 |

`baton`의 요청이 실패하면 이유가 적힌 `Error`를 던져요. 기록의 `main.js:12:3`은 줄과 칸 번호예요. 시작 파일의 이름이 달라도 `main.js`로 나와요.

## 한도

| 무엇 | 한도 | 넘으면 |
| --- | --- | --- |
| 쉬지 않고 계산하는 시간 | 2초 | 확장이 멈춰요 |
| 메모리 | 64 MB | 확장이 멈춰요 |
| 기록과 요청(저장, 알림, 새로고침 등) | 합쳐서 1초에 1,000번 | 확장이 멈춰요 |
| 화면 함수의 응답 | 30초 | 화면에 오류가 나와요 |
| 명령(대화 상자를 기다리는 시간 포함) | 10분 | 알림으로 오류가 나와요 |
| 한 번에 주고받는 데이터(JSON) | 8 MB | 그 요청이나 화면이 실패해요 |
| 화면의 행(목록의 `children`, 표의 행까지 모두 합쳐) | 20,000개 | 나머지가 빠져요 |
| 행의 깊이 | 16단계 | 더 깊은 행이 빠져요 |
| 화면의 글 하나(제목, 이름, 안내, 표의 칸 등) | 1,000자 | 잘려요 |
| `toolbar` / `actions` / `menu` | 6 / 3 / 30개 | 나머지가 빠져요 |
| 양식의 입력(`row` 포함) / `buttons` / 선택 항목 | 100 / 6 / 1,000개 | 나머지가 빠져요 |
| 입력의 글 | 100,000자, 보내는 한 줄 입력의 `value`는 1,000자 | 잘려요 |
| `code`의 글(고쳐 적는 것 포함) / `markdown`의 글 | 1,000,000 / 200,000자 | 잘려요 |
| 한 번에 추천하는 자동 완성 | 5,000개 | 나머지가 빠져요 |
| 자동 완성의 `label`, `detail` / `insert`, `info` | 500 / 20,000자 | 잘려요 |
| `code`의 `triggers` | 한 글자씩 20개 | 나머지는 빠져요 |
| 표의 열 / 열 너비 | 100개 / 40~1,000픽셀 | 넘는 열과 칸은 빠지고, 너비는 맞춰요 |
| `split` 안의 `split` | 세 겹 | 더 깊은 곳은 보이지 않아요 |
| 화면 새로고침 | 0.1초에 한 번 | 모아서 한 번만 해요 |
| 알림 | 10초에 3번 | 띄우지 않고 기록에만 남아요 |
| `views.open`, `editor.open`, `confirm`, `input` | 합쳐서 30초에 15번 | 요청이 실패해요 |
| 기다리는 대화 상자 | 5개 | 요청이 실패해요 |
| 저장소 하나 | 5 MB | 저장이 실패하고 전의 값은 남아요 |
| 탭의 `key` / 되살릴 `params` | 256바이트 / 64 KB | 열지 못해요 / 탭이 되살아나지 않아요 |
| 타이머 | 한꺼번에 1,024개 | `setTimeout`이 오류를 던져요 |
| `files.read` / `files.write`의 파일 하나 | 1 MB | 요청이 실패해요 |
| `files.saveAs`로 저장 중인 파일 | 한꺼번에 4개, 하나에 최대 4 GB(1 MB씩 나눠 보냄) | `saveAs`나 `write`가 실패해요 |
| `fetch`의 보내는 본문 / 받는 본문 | 5 MB / 5 MB | 요청이 실패해요 |
| 동시에 보내는 `fetch` | 6개 | 순서대로 기다려요 |
| `fetch`의 `timeout` | 기본 30초, 최대 120초 | 요청이 실패해요 |
| `socket.connect`, `ipc.connect`의 `timeout` | 기본 30초, 최대 120초 | 연결이 실패해요 |
| 열었거나 연결 중인 소켓과 앱 연결 | 합쳐서 16개 | `connect`가 실패해요 |
| 소켓과 앱 연결의 `read` 한 번 | 64 KB | 나머지는 다음 `read`에 와요 |
| 소켓과 앱 연결의 `write` | 1 MB씩 나눠 보냄 | 크기는 메모리 한도 안에서 자유예요 |
| TLS `ca`, `cert`, `key`(PEM 글 또는 파일) | 각각 100 KB | `connect`, `startTls`, `pickPem`이 실패해요 |
| TLS `alpn` 프로토콜 | 최대 8개, 각 1~255바이트 ASCII | `connect`, `startTls`가 실패해요 |
| `socket.pickPem`으로 기억하는 PEM 파일 | 확장마다 100개 | 가장 오래된 것부터 잊어요 |
| 동시에 실행·대기하는 `baton.dns` 조회 | 동시 4개 / 대기 64개 | 64개까지는 순서대로 기다리고, 그 이상은 실패해요 |
| `baton.dns`의 `timeout` | 기본 10초, 최대 60초 | 조회가 실패해요 |
| DNS 응답 하나의 레코드 수 / 전체 크기 | 100개 / 64 KB | 조회가 실패해요 |
| SRV 결과로 `socket.connect`에 자동 허용되는 대상 | 조회당 32개, 실행당 256개 | 초과한 대상은 따로 권한이 필요해요 |
| 열었거나 여는 중인 서버 | 4개 | `start`가 실패해요 |
| 서버가 한 번에 답하는 `fetch` | 32개 | 순서대로 기다려요 |
| 서버의 `fetch`가 받는 본문 / 답하는 본문 | 5 MB / 5 MB | 요청이 거절돼요 / 500이에요 |
| 서버의 `fetch`가 답하는 `Response`의 헤더 | 모두 64 KB | 500이에요 |
| 서버의 `fetch`의 답 | 30초 | 504예요 |
| `files.list` | 기본 5,000개, 최대 20,000개 | 나머지가 빠져요 |
| 열린 SQLite 데이터베이스 | 8개 | `open`이 실패해요 |
| SQLite 데이터베이스당 기다리는 요청 | 16개 | 요청이 실패해요 |
| `sqlite.query`의 `limit` / 응답 크기 | 기본 1,000개(최대 20,000개) / 약 4 MB | `more`가 `true`가 돼요(첫 행이 약 4 MB를 넘으면 실패해요) |
| `sqlite.query`, `sqlite.exec`의 `timeout` | 기본 30초, 최대 10분 | 쿼리가 취소되고 실패해요 |
| SQL 문·스크립트 하나의 길이 | 1 MB | 요청이 실패해요 |
| `files.search` | 기본 200곳, 최대 2,000곳 | 나머지가 빠져요 |
| `files.search`의 줄 하나 | 500자 | 잘려요 |
| `git.log` | 기본 50개, 최대 200개 | `skip`으로 이어서 받아요 |
| 폴더에서 불러오는 파일 | 하나에 1 MB, 모두 500개와 30 MB | 큰 파일은 빠지고, 합계를 넘으면 불러오지 못해요 |

오래 걸리는 계산은 나눠서 하고, 사이마다 `await new Promise((resolve) => setTimeout(() => resolve(null)))`로 쉬세요. 2초는 쉴 때마다 새로 세요.

## TypeScript와 npm 패키지

`main.js`는 `// @ts-check`와 `baton.d.ts` 덕분에 TypeScript 없이도 편집기가 틀린 곳을 알려줘요. 파일을 나누거나 npm 패키지를 쓰려면 하나로 묶으세요.
Baton은 시작 파일 하나만 실행하고, `import`와 `require`로 다른 파일을 불러오지 못해요.

1. 확장 폴더에서 `npm init -y`와 `npm install --save-dev --save-exact esbuild typescript`를 실행하세요. `--save-exact`는 버전을 고정해요.
2. 코드를 `src/main.ts`로 옮기고 `main.js`와 `jsconfig.json`은 지우세요.
3. `tsconfig.json`을 만드세요. `lib`와 `types`를 이렇게 두면 확장에 없는 DOM이나 Node 기능을 쓸 때 편집기가 알려줘요.

   ```json
   {
     "compilerOptions": {
       "strict": true,
       "target": "ES2023",
       "lib": ["ES2023"],
       "types": [],
       "module": "ESNext",
       "moduleResolution": "bundler",
       "noEmit": true
     },
     "include": ["src", "baton.d.ts"]
   }
   ```

4. `extension.json`의 `main`을 `"dist/main.js"`로 바꾸세요.
5. 이 명령을 켜 두면 저장할 때마다 묶고, Baton이 다시 불러와요.

   ```sh
   npx esbuild src/main.ts --bundle --format=iife --target=es2023 --outfile=dist/main.js --watch
   ```

   esbuild는 타입을 검사하지 않으니 `npx tsc`도 가끔 실행하세요.

알아 두면 좋은 것
- `--minify`는 쓰지 마세요. 기록의 줄 번호를 알아볼 수 없고, 다른 사람이 코드를 확인하기도 어려워요.
- 한글이 `\uD55C`처럼 바뀌는 것이 싫으면 `--charset=utf8`을 더하세요.
- `fs`, `net`, `child_process`처럼 Node에 든 기능을 쓰는 패키지는 그대로 쓸 수 없어요. 묶을 때 "Could not resolve"가 나와요.
  `net`이나 `tls`만 쓰는 패키지(DB 드라이버 등)는 연결하는 부분을 [`baton.socket`](#서버에-직접-연결하기소켓)으로 바꾸면 쓸 수도 있어요. `Buffer`는 없어요.
- 브라우저에 있는 것 가운데 `fetch`, `URL`, `TextEncoder` 등은 [있고](#있는-것과-없는-것), `FormData`, `Blob`, `crypto`, `structuredClone`은 없어요.
- `Intl`이 없어서 `toLocaleString("ko-KR")`이 한국어 형식으로 나오지 않아요. 날짜와 숫자는 직접 꾸미세요.
- 파일 맨 바깥에서는 `await`를 쓸 수 없어요. 함수 안에서 쓰세요.

## 다른 사람에게 배포하기

Baton의 확장 목록은 [Baton-IDE/extensions](https://github.com/Baton-IDE/extensions) 저장소에서 와요. 내 확장을 올리려면 이렇게 하세요.

1. `publisher`에 내 GitHub 이름, `homepage`에 공개된 소스 저장소, `license`에 라이선스, `baton`에 쓸 수 있는 가장 낮은 버전을 적어요.
2. 그 저장소를 포크하고, `id`와 이름이 같은 폴더에 `extension.json`, 시작 파일, `README.md`, `LICENSE`를 복사한 뒤 PR을 보내요.
3. 코드를 읽고 써본 뒤에 병합해요. 무엇을 확인하는지는 [규칙](https://github.com/Baton-IDE/extensions/blob/main/CONTRIBUTING.ko.md#코드-확장-contributescode)에 있어요.

업데이트할 때는 `version`을 올려 PR을 다시 보내면 돼요.

## 일부러 막아 둔 것

확장은 Baton과 떨어진 곳에서 실행되고, `baton`이 주는 것 말고는 밖으로 나갈 길이 없어요. 그래서 확장이 할 수 있는 일은 이 안내서에 적힌 것이 전부예요.

- **앞으로도 못 해요**: 컴퓨터의 프로그램 실행, 계정과 토큰 보기, 대화 내용 읽기, 에이전트에게 메시지 보내기, 권한 요청에 대신 답하기,
  터미널에 입력하기, 다른 확장의 데이터 보기, HTML로 직접 그리기.
- **사용자의 [허락](#권한)을 받아야 해요**: 파일 읽기와 쓰기, Git 기록과 수정 기록 읽기, 지금 연 파일 알기, 웹 요청 보내기, 서버에 직접 연결하기, 이 컴퓨터에 웹 서버 열기, 이 컴퓨터의 앱(Discord)과 연결하기, 비밀번호 보관, 화면을 열지 않아도 계속 동작하기.
- **나중에 더할 계획이에요**: 목록의 검색 칸과 배지, 펼칠 때 불러오는 하위 행.

계획은 [DESIGN.md](../../../extensions/DESIGN.md)에 있고 바뀔 수 있어요.

## 아이콘 이름

다른 이름을 쓰면 기본 아이콘이 나와요.

`a-large-small` `arrow-down` `arrow-down-to-line` `arrow-left` `arrow-left-right` `arrow-right` `arrow-up`
`arrow-up-from-line` `asterisk` `atom` `ban` `battery` `battery-charging` `battery-full` `battery-low`
`battery-medium` `battery-warning` `bell` `blocks` `book-open` `bot` `braces` `building-2` `calendar` `case-sensitive`
`chart-pie` `check` `chevron-down` `chevron-left` `chevron-right` `chevron-up` `chevrons-down-up` `chevrons-up-down`
`circle-alert` `circle-check` `circle-user` `circle-x` `clock` `close` `cloud-download` `columns-2` `copy` `cpu`
`dash` `delete` `download` `ellipsis` `ellipsis-vertical` `external-link` `eye` `eye-off` `file` `file-braces`
`file-code-corner` `file-diff` `file-pen` `file-plus` `file-text` `files` `film` `folder` `folder-closed`
`folder-open` `folder-plus` `frame` `gallery-vertical-end` `git-branch` `git-commit-horizontal` `github` `globe`
`hard-drive` `heart` `heart-off` `image` `inbox` `info` `inspector` `layers` `layout-dashboard` `list-checks` `loader`
`loader-circle` `lock` `log-in` `map` `maximize` `memory-stick` `menu` `message-circle-question-mark` `message-square`
`mic` `minimize` `minus` `moon` `network` `palette` `panel-bottom` `panel-bottom-open` `panel-left` `panel-left-close`
`panel-left-open` `panel-right` `panel-right-close` `panel-right-open` `paperclip` `pause` `pencil` `play` `plug`
`plus` `redo` `redo-2` `refresh-cw` `regex` `replace` `replace-all` `resize-corner` `rotate-cw` `rows-2` `search`
`settings` `settings-2` `shield-check` `sliders-horizontal` `sort-ascending` `sort-descending` `square`
`square-terminal` `star` `star-fill` `star-off` `sun` `tally-1` `terminal` `text-wrap` `thumbs-down` `thumbs-up`
`trash` `triangle-alert` `undo` `undo-2` `upload` `user` `users` `whole-word` `window-close` `window-maximize`
`window-minimize` `window-restore` `workflow` `wrench`
