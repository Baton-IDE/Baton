// Baton 코드 확장이 쓸 수 있는 전역(baton, console, 타이머, fetch 등)의 타입이에요. api 1.
//
// 이 파일은 편집기의 자동 완성과 검사에만 쓰이고, 실행되지 않아요. 고치지 마세요.
// - 표준 JavaScript(ES2023)와 여기 적힌 것만 있어요. DOM, Node.js, FormData, Blob, import, require는 없어요.
// - 파일, Git, 수정 기록, 지금 연 파일, 웹 요청, 소켓, 비밀번호는 extension.json에 권한을 적고 사용자가 허락해야 쓸 수 있어요.
// - 한 번에 2초 넘게 계산하거나 메모리를 64 MB 넘게 쓰면 Baton이 확장을 멈춰요.
// - 기록과 요청(저장, 알림, 새로고침 등)이 합쳐서 1초에 1,000번을 넘어도 멈춰요.
// - 한 번에 주고받는 데이터(화면 하나, 저장하는 값 하나 등)는 JSON으로 8 MB까지예요.
//
// 안내서: https://github.com/Baton-IDE/Baton/blob/main/native/crates/ext/GUIDE.md

/**
 * Baton에 들어 있는 아이콘 이름이에요. 다른 이름을 쓰면 `"blocks"` 아이콘이 나와요.
 */
type IconName =
  | "a-large-small"
  | "arrow-down"
  | "arrow-down-to-line"
  | "arrow-left"
  | "arrow-left-right"
  | "arrow-right"
  | "arrow-up"
  | "arrow-up-from-line"
  | "asterisk"
  | "atom"
  | "ban"
  | "battery"
  | "battery-charging"
  | "battery-full"
  | "battery-low"
  | "battery-medium"
  | "battery-warning"
  | "bell"
  | "blocks"
  | "book-open"
  | "bot"
  | "braces"
  | "building-2"
  | "calendar"
  | "case-sensitive"
  | "chart-pie"
  | "check"
  | "chevron-down"
  | "chevron-left"
  | "chevron-right"
  | "chevron-up"
  | "chevrons-down-up"
  | "chevrons-up-down"
  | "circle-alert"
  | "circle-check"
  | "circle-user"
  | "circle-x"
  | "clock"
  | "close"
  | "cloud-download"
  | "columns-2"
  | "copy"
  | "cpu"
  | "dash"
  | "delete"
  | "download"
  | "ellipsis"
  | "ellipsis-vertical"
  | "external-link"
  | "eye"
  | "eye-off"
  | "file"
  | "file-braces"
  | "file-code-corner"
  | "file-diff"
  | "file-pen"
  | "file-plus"
  | "file-text"
  | "files"
  | "film"
  | "folder"
  | "folder-closed"
  | "folder-open"
  | "folder-plus"
  | "frame"
  | "gallery-vertical-end"
  | "git-branch"
  | "git-commit-horizontal"
  | "github"
  | "globe"
  | "hard-drive"
  | "heart"
  | "heart-off"
  | "image"
  | "inbox"
  | "info"
  | "inspector"
  | "layers"
  | "layout-dashboard"
  | "list-checks"
  | "loader"
  | "loader-circle"
  | "lock"
  | "log-in"
  | "map"
  | "maximize"
  | "memory-stick"
  | "menu"
  | "message-circle-question-mark"
  | "message-square"
  | "mic"
  | "minimize"
  | "minus"
  | "moon"
  | "network"
  | "palette"
  | "panel-bottom"
  | "panel-bottom-open"
  | "panel-left"
  | "panel-left-close"
  | "panel-left-open"
  | "panel-right"
  | "panel-right-close"
  | "panel-right-open"
  | "paperclip"
  | "pause"
  | "pencil"
  | "play"
  | "plug"
  | "plus"
  | "redo"
  | "redo-2"
  | "refresh-cw"
  | "regex"
  | "replace"
  | "replace-all"
  | "resize-corner"
  | "rotate-cw"
  | "rows-2"
  | "search"
  | "settings"
  | "settings-2"
  | "shield-check"
  | "sliders-horizontal"
  | "sort-ascending"
  | "sort-descending"
  | "square"
  | "square-terminal"
  | "star"
  | "star-fill"
  | "star-off"
  | "sun"
  | "tally-1"
  | "terminal"
  | "text-wrap"
  | "thumbs-down"
  | "thumbs-up"
  | "trash"
  | "triangle-alert"
  | "undo"
  | "undo-2"
  | "upload"
  | "user"
  | "users"
  | "whole-word"
  | "window-close"
  | "window-maximize"
  | "window-minimize"
  | "window-restore"
  | "workflow"
  | "wrench"
  | (string & {});

/**
 * 색의 뜻이에요. 실제 색은 사용자의 테마에 맞춰 Baton이 정해요.
 * 여기 없는 값을 화면에 쓰면 그 화면 전체가 오류로 나와요.
 */
type Tone = "normal" | "muted" | "accent" | "ok" | "warn" | "danger";

/** 실행할 명령이에요. `baton.commands.on`으로 등록한 것이면 돼요. */
interface Invoke {
  /** 이 확장의 명령 id예요. */
  command: string;
  /** 명령 함수가 받을 값이에요(JSON으로 바꿀 수 있는 값). 없으면 `null`을 받아요. */
  args?: unknown;
}

/**
 * 버튼이나 메뉴 항목이에요. 실행할 `command`와 `args`를 버튼에 바로 적어요.
 * 명령이 끝날 때까지 다시 누를 수 없고, 명령이 실패하면 Baton이 오류 알림을 띄워요.
 */
interface Button extends Invoke {
  /** 이름이에요(1,000자까지). 아이콘만 보이는 곳에서는 마우스를 올리면 나와요. */
  label: string;
  /**
   * 도구 모음(`toolbar`)과 행 버튼(`actions`)의 아이콘이에요. 거기서는 이름 없이 아이콘만 보이니 꼭 적으세요.
   * 메뉴와 안내 화면에서는 이름만 보여요.
   */
  icon?: IconName;
  /** 삭제처럼 되돌리기 어려운 일을 빨갛게 보여줘요. 도구 모음과 `actions`의 아이콘 버튼에는 적용되지 않아요. */
  danger?: boolean;
  /** `true`면 누를 수 없어요. 기본값은 `false`예요. */
  disabled?: boolean;
  /** `true`면 입력 양식의 주 버튼이에요. 기본값은 `false`예요. */
  primary?: boolean;
}

/** 열린 폴더 안의 파일이에요. */
interface OpenFile {
  /** 폴더부터의 경로예요. `/`로 나눠요. 예: `"src/main.rs"` */
  path: string;
  /** 이동할 줄이에요. 1부터 세는 정수예요. */
  line?: number;
}

/** 이 확장의 탭 화면이에요. */
interface OpenView {
  /** extension.json에서 `"place": "tab"`인 화면의 id예요. */
  view: string;
  /** 같은 화면의 탭을 구분해요(256바이트까지, 기본값 `""`). 이미 열린 key면 새로 열지 않고 그 탭으로 가요. */
  key?: string;
  /** 화면을 받기 전까지 보일 탭 이름이에요. 그 뒤에는 {@link Page.title}이 먼저예요. */
  title?: string;
  /**
   * 화면 함수가 받을 값이에요(JSON으로 바꿀 수 있는 값). Baton을 다시 켤 때 탭과 함께 되살아나요.
   * 64 KB를 넘으면 그 탭은 되살아나지 않으니, 내용은 저장소에 두고 id만 넘기세요.
   */
  params?: unknown;
}

/** 행을 누르면 열 것: 파일(`path`) 또는 이 확장의 탭(`view`)이에요. */
type Target = OpenFile | OpenView;

/** 목록의 행 하나예요. 글은 모두 한 줄로 보이고 1,000자에서 잘려요. */
interface Row {
  /**
   * 화면 안에서 겹치지 않는 id예요. 새로 그려도 선택과 접힘이 이 id로 이어지니, 순서 번호 대신
   * 바뀌지 않는 값을 쓰세요.
   */
  id: string;
  title: string;
  /** 제목 바로 뒤에 흐리게 나와요. */
  subtitle?: string;
  /** 오른쪽 끝에 흐리게 나와요. 줄 번호나 개수처럼 짧은 것에 좋아요. */
  detail?: string;
  icon?: IconName;
  /** 파일 경로예요. `icon` 대신 그 파일 종류의 아이콘이 나와요. 누르면 열리게 하려면 `open`도 적으세요. */
  file?: string;
  /** 제목과 아이콘의 색이에요. 기본값은 `"normal"`이에요. */
  tone?: Tone;
  /** 마우스를 올리면 나오는 설명이에요. */
  tooltip?: string;
  /** 마우스를 올리면 오른쪽에 나오는 버튼이에요. 3개까지고, 나머지는 빠져요. */
  actions?: Button[];
  /** 오른쪽 클릭 메뉴예요. 30개까지고, 나머지는 빠져요. */
  menu?: Button[];
  /** 누르면 열어요. `command`도 있으면 `open`만 써요. */
  open?: Target;
  /** 누르면 실행해요. */
  command?: Invoke;
  /** 아래에 접히는 행이에요. 16단계까지예요. `open`과 `command`가 없으면 행을 눌러 펴고 접어요. */
  children?: Row[];
  /** `true`면 `children`이 처음에 접혀 있어요. 그 뒤에는 사용자가 정한 대로예요. */
  collapsed?: boolean;
}

/** 접을 수 있는 구역이에요. 제목 옆에 행 개수가 나와요. */
interface Section {
  /** 화면 안에서 겹치지 않는 id예요. 새로 그려도 접힘이 이 id로 이어져요. */
  id: string;
  title: string;
  /** `true`면 처음에 접혀 있어요. 그 뒤에는 사용자가 정한 대로예요. */
  collapsed?: boolean;
  rows?: Row[];
}

/** 목록이에요. 행은 `children`과 화면의 다른 목록, 표까지 모두 합쳐 20,000개까지고, 나머지는 빠져요. */
interface ListBody {
  type: "list";
  /** 구역에 들지 않는 행이에요. `sections`보다 위에 나와요. */
  rows?: Row[];
  sections?: Section[];
}

/** 보여줄 것이 없을 때의 안내예요. 가운데에 나와요. */
interface MessageBody {
  type: "message";
  /** 안내 글이에요. 한 줄로 합쳐지고 1,000자까지예요. */
  text: string;
  /** 글의 색이에요. 기본값은 `"normal"`이고, 흐린 글자로 보여요. */
  tone?: Tone;
  /** 글 아래의 버튼이에요. */
  button?: Button;
}

/** 입력 양식이에요. 입력한 값은 명령이 {@link CommandContext.values}로 받아요. */
interface FormBody {
  type: "form";
  /** 위에서부터 차례로 나오는 입력이에요. `row` 안의 것까지 합쳐 100개까지고, 나머지는 빠져요. */
  fields: Field[];
  /** 입력 아래의 버튼이에요. 6개까지고, 나머지는 빠져요. */
  buttons?: Button[];
  /** 한 줄 입력에서 Enter를 누르거나, 어느 입력에서든 ⌘/Ctrl+Enter를 누르면 실행해요. 없으면 아무 일도 없어요. */
  submit?: Invoke;
}

/** 글 입력이에요. */
interface TextField {
  type: "text";
  /** 값의 이름이에요. 화면의 다른 입력, `code`와 겹치면 안 돼요. 겹치면 앞의 것만 값이 와요. */
  id: string;
  /** 입력의 이름이에요. 1,000자까지고, 없으면 나오지 않아요. */
  label?: string;
  /**
   * 들어 있는 글이에요. 기본값은 `""`예요. 100,000자까지고, 한 줄 입력에는 1,000자까지 한 줄로 합쳐 넣어요.
   * 전에 보낸 것과 다를 때만 사용자가 적은 글을 바꿔요. {@link Page.version}도 보세요.
   */
  value?: string;
  /** 비어 있을 때 흐리게 보이는 글이에요. 1,000자까지예요. */
  placeholder?: string;
  /** `true`면 여러 줄 입력이에요. 기본값은 `false`예요. */
  multiline?: boolean;
  /** `true`면 글자가 점으로 보여요. 기본값은 `false`예요. 확장은 값을 그대로 읽어요. */
  password?: boolean;
  /** `true`면 `row` 안에서 짧은 말이 들어갈 만큼만 차지해요. 기본값은 `false`예요. */
  small?: boolean;
  /** `true`면 고칠 수 없어요. 기본값은 `false`예요. 값은 그대로 `values`에 와요. */
  disabled?: boolean;
}

/** 선택 입력의 항목 하나예요. */
interface Choice {
  /** 골랐을 때 `values`에 오는 값이에요. */
  value: string;
  /** 보이는 이름이에요. 1,000자까지고, 없으면 `value`가 보여요. */
  label?: string;
}

/** 여럿 중 하나를 고르는 입력이에요. */
interface SelectField {
  type: "select";
  /** 값의 이름이에요. 화면의 다른 입력, `code`와 겹치면 안 돼요. */
  id: string;
  /** 입력의 이름이에요. 1,000자까지고, 없으면 나오지 않아요. */
  label?: string;
  /** 고른 항목의 `value`예요. 없거나 `options`에 없는 값이면 첫 항목이에요. */
  value?: string;
  /** 고를 항목이에요. 1,000개까지고, 나머지는 빠져요. */
  options: Choice[];
  /** 사용자가 다른 항목을 고르면 실행해요. */
  change?: Invoke;
  /** `true`면 `row` 안에서 짧은 말이 들어갈 만큼만 차지해요. 기본값은 `false`예요. */
  small?: boolean;
  /** `true`면 고를 수 없어요. 기본값은 `false`예요. */
  disabled?: boolean;
}

/** 켜고 끄는 입력이에요. */
interface CheckField {
  type: "check";
  /** 값의 이름이에요. 화면의 다른 입력, `code`와 겹치면 안 돼요. */
  id: string;
  /** 옆에 나오는 이름이에요. 1,000자까지예요. */
  label: string;
  /** 켜져 있는지예요. 기본값은 `false`예요. */
  value?: boolean;
  /** 사용자가 켜거나 끄면 실행해요. */
  change?: Invoke;
  /** `true`면 바꿀 수 없어요. 기본값은 `false`예요. */
  disabled?: boolean;
}

/** 입력 사이에 넣는 설명 글이에요. 값은 없어요. */
interface NoteField {
  type: "note";
  /** 1,000자까지예요. */
  text: string;
  /** 글의 색이에요. 기본값은 `"normal"`이에요. */
  tone?: Tone;
}

/** 입력을 옆으로 나란히 놓아요. 자리가 모자라면 그만큼은 나란히 놓지 않아요. */
interface RowField {
  type: "row";
  /** 나란히 놓을 입력이에요. `row` 안에 `row`는 넣을 수 없어요. */
  fields: Exclude<Field, RowField>[];
}

/** 입력 양식의 한 칸이에요. */
type Field = TextField | SelectField | CheckField | NoteField | RowField;

/** 문법 색이 있는 글이에요. `id`가 있으면 사용자가 고칠 수 있어요. */
interface CodeBody {
  type: "code";
  /**
   * 보여줄 글이에요. 1,000,000자까지고, 나머지는 잘려요. `id`가 있으면 입력의 `value`처럼, 전에 보낸 것과 다를
   * 때만 사용자가 고친 글을 바꿔요.
   */
  text: string;
  /** 언어의 이름(`"rust"`)이나 파일 확장자(`"rs"`)예요. */
  language?: string;
  /** 적으면 고칠 수 있고, 명령이 이 이름으로 글을 받아요. 화면의 입력과 겹치면 안 돼요. 없거나 `""`면 읽기만 해요. */
  id?: string;
  /** 비어 있을 때 흐리게 보이는 글이에요. 1,000자까지예요. */
  placeholder?: string;
  /** ⌘/Ctrl+Enter를 누르면 실행해요. */
  submit?: Invoke;
  /** `true`면 긴 줄을 접어 보여요. 기본값은 `false`예요. */
  wrap?: boolean;
}

/** 표의 열 하나예요. */
interface Column {
  /** 열 제목이에요. 1,000자까지예요. */
  title: string;
  /** 처음 너비(픽셀)예요. 40에서 1,000 사이로 맞춰요. 없으면 Baton이 정하고, 사용자가 바꿀 수 있어요. */
  width?: number;
  /** 글을 붙이는 쪽이에요. 기본값은 `"left"`예요. 숫자는 `"right"`가 읽기 좋아요. */
  align?: "left" | "right";
}

/** 표의 칸 하나예요. 글은 1,000자까지예요. `null`은 흐린 `NULL`로 보여요. 객체나 배열을 넣으면 JSON 글로 보여요. */
type Cell = string | number | boolean | null;

/** 표의 행 하나예요. */
interface TableRow {
  /** 화면을 새로 보내도 선택이 이어지게 하는 값이에요. */
  id?: string;
  /** 열 순서대로예요. 모자라면 빈칸이고, 열보다 많으면 빠져요. */
  cells: Cell[];
  /** 행의 색이에요. 기본값은 `"normal"`이에요. */
  tone?: Tone;
  /** 오른쪽 클릭 메뉴예요. 30개까지고, 나머지는 빠져요. */
  menu?: Button[];
  /** 더블 클릭하거나 Enter를 누르면 열어요. `command`도 있으면 `open`만 써요. */
  open?: Target;
  /** 더블 클릭하거나 Enter를 누르면 실행해요. */
  command?: Invoke;
}

/** 표예요. 정렬, 열 너비, 복사는 Baton이 해요. */
interface TableBody {
  type: "table";
  /** 100개까지고, 나머지는 빠져요. */
  columns: Column[];
  /** 화면의 다른 표, 목록까지 모두 합쳐 20,000개까지고, 나머지는 빠져요. */
  rows?: TableRow[];
  /** 마지막 행 아래의 버튼이에요. 행을 더 불러올 때 써요. */
  more?: Button;
  /** 행이 없을 때 대신 보이는 글이에요. 1,000자까지예요. */
  empty?: string;
}

/** 마크다운 글이에요. */
interface MarkdownBody {
  type: "markdown";
  /** 200,000자까지고, 나머지는 잘려요. 이미지는 불러오지 않아요. */
  text: string;
}

/** 기다리는 중이라는 표시예요. */
interface LoadingBody {
  type: "loading";
  /** 함께 보일 글이에요. 1,000자까지예요. */
  text?: string;
}

/** 화면을 둘로 나눠요. 세 겹까지 나눌 수 있고, 더 깊이 나눈 곳은 보이지 않아요. */
interface SplitBody {
  type: "split";
  /** `"down"`(기본값)이면 `second`가 `first` 아래에, `"right"`면 오른쪽에 있어요. */
  direction?: "down" | "right";
  first: Body;
  second: Body;
  /** 처음에 `first`가 차지하는 비율이에요. 기본값은 0.5고, 0.1에서 0.9 사이로 맞춰요. 사용자가 바꿀 수 있어요. */
  size?: number;
}

/** 화면의 내용이에요. */
type Body = ListBody | MessageBody | FormBody | CodeBody | TableBody | MarkdownBody | LoadingBody | SplitBody;

/** 화면 위쪽의 알림이에요. 예: 왜 실패했는지. */
interface Banner {
  /** 1,000자까지예요. */
  text: string;
  /** 알림의 색이에요. 기본값은 `"normal"`이에요. */
  tone?: Tone;
  /** 알림의 버튼이에요. */
  button?: Button;
}

/** 화면 함수가 돌려주는 값이에요. */
interface Page {
  /** 탭 이름이에요. 사이드바 화면에서는 쓰지 않아요. */
  title?: string;
  /** 화면 위쪽의 아이콘 버튼이에요. 6개까지고, 나머지는 빠져요. */
  toolbar?: Button[];
  /** `body` 위의 알림이에요. */
  banner?: Banner;
  /**
   * 화면을 새로 보내도 사용자가 입력한 값은 그대로예요. 이 값(JSON으로 바꿀 수 있는 값)을 전과 다르게 보내면
   * 모든 입력과 `code`가 보낸 값으로 돌아가요. 보낸 뒤에 입력을 비울 때 써요.
   */
  version?: unknown;
  body: Body;
}

/** 화면 함수가 받는 값이에요. */
interface ViewContext {
  /** 탭을 열 때 준 key예요. 사이드바 화면에서는 `""`예요. */
  key: string;
  /** 탭을 열 때 준 params예요. 주지 않았거나 사이드바 화면이면 `null`이에요. */
  params: any;
}

interface ToastOptions {
  /** `"ok"`, `"warn"`, `"danger"`는 아이콘이 달라요. 나머지는 모두 같은 모양이에요. */
  tone?: Tone;
}

interface ConfirmOptions {
  /** 제목이에요. 앞에 확장 이름이 붙어요. */
  title: string;
  /** 제목 아래의 설명이에요. 1,000자까지예요. */
  text?: string;
  /** 확인 버튼의 이름이에요. 기본값은 `"확인"`이에요. */
  ok?: string;
  /** `true`면 확인 버튼이 빨개요. */
  danger?: boolean;
}

interface InputOptions {
  /** 제목이에요. 앞에 확장 이름이 붙어요. */
  title: string;
  /** 처음에 들어 있는 글이에요. */
  value?: string;
  /** 비어 있을 때 흐리게 보이는 글이에요. */
  placeholder?: string;
}

interface OpenFileOptions {
  /** 이동할 줄이에요. 1부터 세는 정수예요. */
  line?: number;
}

/** 열린 폴더예요. */
interface BatonWorkspace {
  /** 폴더의 이름이에요. 경로는 알 수 없어요. 열린 폴더가 없으면 `null`이에요. */
  readonly name: string | null;
  /**
   * 다른 폴더를 열거나 폴더를 닫으면 불러요. 돌려받은 함수를 부르면 더는 알리지 않아요.
   * 보이는 화면은 Baton이 알아서 다시 물어보니 여기서 `refresh`하지 않아도 돼요.
   */
  onChange(listener: (name: string | null) => void): () => void;
}

/** 이 확장의 화면이에요. 화면은 extension.json의 `contributes.views`에도 적어야 해요. */
interface BatonViews {
  /**
   * 화면이 무엇을 보여줄지 정해요. 화면이 보일 때와 `refresh`할 때 불러요. 30초 안에 답해야 해요.
   * 확장이 시작될 때 바로 등록하세요.
   */
  provide(view: string, render: (context: ViewContext) => Page | Promise<Page>): void;
  /**
   * 화면을 다시 물어보게 해요. 보이지 않는 화면은 다음에 보일 때 물어봐요. 자주 불러도 되고, 0.1초에 한 번으로 모아요.
   * `key`를 주면 그 탭만, 주지 않으면 그 화면의 탭을 모두 다시 물어봐요.
   */
  refresh(view: string, key?: string): Promise<void>;
  /**
   * 이 확장의 탭 화면을 열거나, 이미 열려 있으면 그 탭으로 가요. 열린 폴더가 있어야 해요.
   * `views.open`, `editor.open`, `ui.confirm`, `ui.input`은 합쳐서 30초에 15번까지예요.
   */
  open(target: OpenView): Promise<void>;
}

/** 명령 함수가 두 번째로 받는 값이에요. */
interface CommandContext {
  /**
   * 명령을 실행한 화면의 입력과 `id` 있는 `code`에 지금 들어 있는 값이에요. 이름은 `id`예요. `text`, `select`,
   * `code`는 글이고 `check`는 `true`나 `false`예요. 명령 팔레트나 {@link BatonCommands.run}으로 실행하면 `{}`예요.
   */
  values: Record<string, any>;
}

/** 이 확장의 명령이에요. 명령 팔레트에 나오게 하려면 extension.json의 `contributes.commands`에도 적으세요. */
interface BatonCommands {
  /**
   * 명령을 등록해요. 버튼이나 행에 적은 `args`를 받고, 없거나 명령 팔레트에서 실행했으면 `null`을 받아요.
   * 두 번째로는 화면에 입력한 값 등({@link CommandContext})을 받아요.
   * 대화 상자를 기다리는 시간까지 10분 안에 끝나야 해요. 돌려받은 함수를 부르면 등록을 지워요.
   */
  on(command: string, run: (args: any, context: CommandContext) => unknown): () => void;
  /** 이 확장이 등록한 명령을 실행하고, 그 함수가 돌려준 값을 받아요. */
  run(command: string, args?: unknown): Promise<any>;
}

/** 값을 이름(key)으로 저장해요. 값은 JSON으로 바꿀 수 있어야 하고, 저장소 하나에 모두 합쳐 5 MB까지예요. */
interface StorageArea {
  /** 저장한 값이에요. 없으면 `null`이에요. */
  get<T = any>(key: string): Promise<T | null>;
  /** 저장해요. 5 MB를 넘으면 실패하고, 전에 저장한 값은 그대로예요. */
  set(key: string, value: unknown): Promise<void>;
  delete(key: string): Promise<void>;
  /** 저장한 이름을 모두 알려줘요. */
  keys(): Promise<string[]>;
}

/** 이 확장만 쓰는 저장소예요. 모든 폴더에서 같은 값이 보여요. */
interface BatonStorage extends StorageArea {
  /** 열린 폴더마다 따로인 저장소예요. 폴더마다 5 MB까지고, 열린 폴더가 없으면 실패해요. */
  readonly workspace: StorageArea;
}

/** 알림과 대화 상자예요. 어느 확장이 띄웠는지 항상 이름이 함께 나와요. */
interface BatonUi {
  /** 알림을 띄워요. 한 줄로 1,000자까지예요. 10초에 3번까지고, 넘으면 띄우지 않고 기록에만 남겨요. */
  toast(text: string, options?: ToastOptions): Promise<void>;
  /**
   * 물어보고 기다려요. 확인하면 `true`, 취소하거나 닫으면 `false`예요. 열린 폴더가 있어야 해요.
   * 앞의 대화 상자가 닫힐 때까지 5개가 기다릴 수 있어요. 횟수는 {@link BatonViews.open}과 함께 세요.
   */
  confirm(options: ConfirmOptions): Promise<boolean>;
  /**
   * 한 줄을 입력받아요. 취소하거나 닫으면 `null`, 비워 두고 확인하면 `""`예요. 열린 폴더가 있어야 해요.
   * 한도는 `confirm`과 같아요.
   */
  input(options: InputOptions): Promise<string | null>;
  /**
   * 주소를 기본 브라우저로 열어요. 권한이 필요 없고 `http`, `https` 주소만 돼요. 이 확장이 연 서버는 바로 열고,
   * 다른 주소는 Baton이 주소를 보여주며 매번 물어봐요. 열면 `true`, 취소하면 `false`예요.
   */
  openUrl(url: string | URL): Promise<boolean>;
}

/** 편집기에서 앞에 보이는 파일이에요. 내용은 없어요. */
interface ActiveFile {
  /** 폴더부터의 경로예요. `/`로 나눠요. */
  path: string;
  /** 파일 이름으로 정한 언어예요. 예: `"rust"`, `"typescript"`. 모르는 종류면 `null`이에요. */
  language: string | null;
}

interface FileListOptions {
  /** 이 패턴에 맞는 파일만 받아요. 예: `"src/**"` */
  glob?: string;
  /** 받을 개수예요. 기본값은 5,000, 최대 20,000이에요. */
  limit?: number;
}

interface FileSearchOptions {
  /** 찾을 글이에요. */
  query: string;
  /** `true`면 `query`가 정규식이에요. */
  regex?: boolean;
  /** `true`면 대소문자를 구분해요. */
  matchCase?: boolean;
  /** `true`면 낱말 전체가 맞아야 해요. */
  wholeWord?: boolean;
  /** 이 패턴에 맞는 파일에서만 찾아요. */
  glob?: string;
  /** 받을 개수예요. 기본값은 200, 최대 2,000이에요. */
  limit?: number;
}

/** 찾은 줄 하나예요. */
interface SearchHit {
  path: string;
  /** 1부터 세는 줄 번호예요. */
  line: number;
  /** 그 줄의 글이에요. 500자까지예요. */
  text: string;
}

interface FileStat {
  /** 바이트 수예요. */
  size: number;
  /** 마지막으로 바뀐 때예요(1970년부터의 밀리초). */
  modified: number;
}

/**
 * 열린 폴더의 파일이에요. 경로는 폴더부터 `/`로 나눠 적어요.
 * 읽는 함수는 `files.read` 권한, 바꾸는 함수는 `files.write` 권한이 있어야 하고, 권한에 적은 경로만 돼요.
 * `.env*`, 개인 키, `.git/`, `.baton/`처럼 늘 막힌 파일은 권한이 있어도 안 돼요.
 */
interface BatonFiles {
  /** 파일의 글(UTF-8)을 읽어요. 1 MB까지예요. `files.read` 권한이 필요해요. */
  read(path: string): Promise<string>;
  /** 파일 경로 목록이에요. `.gitignore`를 따르고 `.`으로 시작하는 이름은 빼요. `files.read` 권한이 필요해요. */
  list(options?: FileListOptions): Promise<string[]>;
  /** 파일 안에서 글을 찾아요. `files.read` 권한이 필요해요. */
  search(options: FileSearchOptions): Promise<SearchHit[]>;
  /** 파일의 크기와 바뀐 때예요. 없으면 `null`이에요. `files.read` 권한이 필요해요. */
  stat(path: string): Promise<FileStat | null>;
  /** 파일을 만들거나 내용을 바꿔요. 없는 폴더도 만들어요. 1 MB까지예요. `files.write` 권한이 필요해요. */
  write(path: string, text: string): Promise<void>;
  /** 파일 하나의 이름이나 위치를 바꿔요. 있는 파일은 덮어쓰지 않아요. `files.write` 권한이 필요해요. */
  rename(from: string, to: string): Promise<void>;
  /** 파일 하나를 휴지통으로 보내요. `files.write` 권한이 필요해요. */
  trash(path: string): Promise<void>;
  /**
   * 폴더의 파일이 바뀌면 불러요. 무엇이 바뀌었는지는 알려주지 않아요. 돌려받은 함수를 부르면 더는 알리지 않아요.
   * `files.read` 권한이 없으면 부르지 않아요.
   */
  onChange(listener: () => void): () => void;
}

interface GitStatusFile {
  path: string;
  /** git의 상태 글자예요. 예: `"M"`(수정), `"A"`(추가), `"D"`(삭제), `"R"`(이름 바꿈), `"?"`(추적 안 함), `"U"`(충돌) */
  status: string;
  /** `true`면 스테이지에 올린 변경이에요. */
  staged: boolean;
}

interface GitStatus {
  /** 지금 브랜치의 이름이에요. */
  branch: string;
  /** 원격보다 앞선 커밋 수예요. */
  ahead: number;
  /** 원격보다 뒤처진 커밋 수예요. */
  behind: number;
  files: GitStatusFile[];
}

interface GitLogOptions {
  /** 건너뛸 개수예요. */
  skip?: number;
  /** 받을 개수예요. 기본값은 50, 최대 200이에요. */
  limit?: number;
}

interface GitCommit {
  hash: string;
  /** 부모 커밋의 hash예요. */
  parents: string[];
  /** 커밋 메시지의 첫 줄이에요. */
  subject: string;
  author: string;
  /** 커밋한 때예요(1970년부터의 밀리초). */
  time: number;
  /** 이 커밋을 가리키는 브랜치와 태그예요. */
  refs: string[];
}

interface GitCommitFile {
  path: string;
  /** git의 상태 글자예요. */
  status: string;
}

interface GitDiffOptions {
  /** `true`면 스테이지에 올린 변경을 봐요. */
  staged?: boolean;
  /** 이 커밋의 변경을 봐요. */
  commit?: string;
}

/** 한 파일의 바뀌기 전과 후의 글이에요. 그쪽에 파일이 없으면 `null`이에요. */
interface GitDiff {
  before: string | null;
  after: string | null;
}

/** 열린 폴더의 Git 기록이에요. 모두 `git.read` 권한이 필요해요. 바꾸는 것은 없어요. */
interface BatonGit {
  /** 지금 상태예요. Git 저장소가 아니면 `null`이에요. `git.read` 권한이 필요해요. */
  status(): Promise<GitStatus | null>;
  /** 커밋 목록이에요. 새것부터예요. `git.read` 권한이 필요해요. */
  log(options?: GitLogOptions): Promise<GitCommit[]>;
  /** 커밋에서 바뀐 파일이에요. `git.read` 권한이 필요해요. */
  commitFiles(hash: string): Promise<GitCommitFile[]>;
  /** 파일 하나의 변경 내용이에요. `git.read` 권한이 필요해요. */
  diff(path: string, options?: GitDiffOptions): Promise<GitDiff>;
}

interface HistoryOptions {
  /** 받을 개수예요. 기본값은 50, 최대 200이에요. */
  limit?: number;
}

/** 히스토리 탭의 수정 기록 하나예요. 누가 고쳤는지는 알려주지 않아요. */
interface HistoryEntry {
  path: string;
  /** 고친 때예요(1970년부터의 밀리초). */
  time: number;
  kind: "added" | "modified" | "deleted";
  /** 늘어난 줄 수예요. 모르면 `null`이거나 없어요. */
  added?: number | null;
  /** 줄어든 줄 수예요. 모르면 `null`이거나 없어요. */
  removed?: number | null;
}

/** 열린 폴더의 수정 기록이에요. */
interface BatonHistory {
  /** 최근 수정 기록이에요. `history.read` 권한이 필요해요. */
  list(options?: HistoryOptions): Promise<HistoryEntry[]>;
}

/** 편집기예요. */
interface BatonEditor {
  /**
   * 열린 폴더 안의 파일을 탭으로 열어요. 경로는 폴더부터 `/`로 나눠 적어요. 없는 파일이나 폴더 밖이면 실패해요.
   * 횟수는 {@link BatonViews.open}과 함께 세요.
   */
  open(path: string, options?: OpenFileOptions): Promise<void>;
  /** 앞에 보이는 파일이에요. 없으면 `null`이에요. `editor.active` 권한이 필요해요. */
  active(): Promise<ActiveFile | null>;
  /**
   * 앞에 보이는 파일이 바뀌면 불러요. 돌려받은 함수를 부르면 더는 알리지 않아요.
   * `editor.active` 권한이 없으면 부르지 않아요.
   */
  onChange(listener: (file: ActiveFile | null) => void): () => void;
}

interface SecretAskOptions {
  /** 비밀번호의 이름이에요. 요청 헤더에 `{{secret:이름}}`처럼 적을 때 써요. */
  name: string;
  /** 입력 창에 보일 제목이에요. 없으면 `name`을 써요. */
  title?: string;
  /**
   * 이 비밀번호를 보낼 수 있는 주소예요. 예: `"https://api.github.com"`.
   * `origin`을 정한 비밀번호만 `{{secret:이름}}`으로 요청 헤더에 넣을 수 있어요.
   */
  origin?: string;
}

interface SecretSetOptions {
  /** 이 비밀번호를 보낼 수 있는 주소예요. 예: `"https://api.github.com"`. */
  origin?: string;
}

/**
 * 운영체제의 키 저장소로 지키는 비밀번호예요.
 * `secrets` 권한이 필요하고, {@link BatonSecrets.get}은 `secrets.read` 권한이 필요해요.
 */
interface BatonSecrets {
  /**
   * 사용자가 Baton의 창에 비밀번호를 직접 입력하게 해요. 저장하면 `true`, 취소하면 `false`예요.
   * 값은 확장에 주지 않아요. `secrets` 권한이 필요해요.
   */
  ask(options: SecretAskOptions): Promise<boolean>;
  /** 확장이 이미 아는 토큰이나 비밀번호를 보관해요. `secrets` 권한이 필요해요. */
  set(name: string, value: string, options?: SecretSetOptions): Promise<void>;
  /** 그 이름의 비밀번호가 있는지 확인해요. `secrets` 권한이 필요해요. */
  has(name: string): Promise<boolean>;
  /** 저장한 비밀번호를 지워요. `secrets` 권한이 필요해요. */
  delete(name: string): Promise<void>;
  /** 저장한 비밀번호의 이름 목록이에요. `secrets` 권한이 필요해요. */
  keys(): Promise<string[]>;
  /** 저장한 비밀번호의 값을 읽어요. 없으면 `null`이에요. 꼭 필요할 때만 `secrets.read` 권한으로 쓰세요. */
  get(name: string): Promise<string | null>;
}

/** TLS(암호화 연결) 설정이에요. */
interface TlsOptions {
  /** 인증서에서 확인할 서버 이름이에요. 기본값은 연결한 `host`예요. */
  servername?: string;
  /** `false`면 인증서를 확인하지 않아서 누구나 서버인 척할 수 있어요. 기본값은 `true`예요. */
  verify?: boolean;
  /** 이 인증 기관(PEM)이 발급한 인증서나, 여기 넣은 것과 똑같은 인증서만 믿어요. 직접 만든 인증서를 쓰는 서버에 써요. */
  ca?: string;
}

/** `baton.socket.connect`의 설정이에요. */
interface SocketOptions {
  /** 서버의 이름이나 IP 주소예요. */
  host: string;
  /** 1~65535의 정수예요. */
  port: number;
  /** `true`나 설정을 주면 처음부터 암호화해요. 기본값은 `false`예요. */
  tls?: boolean | TlsOptions;
  /** 연결을 기다릴 최대 시간(밀리초)이에요. 기본값은 30,000이고 최대 120,000이에요. */
  timeout?: number;
  /** 연결하는 동안 취소할 때 써요. 연결한 뒤에는 아무 일도 하지 않아요. */
  signal?: AbortSignal | null;
}

/**
 * 열어 둔 연결이에요. `baton.ipc.connect`가 주는 것이고, {@link Socket}도 이것에 `startTls`를 더한 거예요.
 * 다 쓰면 꼭 `close`하세요.
 */
interface IpcConnection {
  /** 지금까지 도착한 것을 64 KB까지 받아요. 상대가 보내기를 끝냈으면 `null`이에요. 한 번에 하나만 부를 수 있어요. */
  read(): Promise<Uint8Array | null>;
  /** 부른 순서대로 보내요. 글은 UTF-8로 바꿔요. 다 보내면 끝나요. */
  write(data: string | BufferSource): Promise<void>;
  /** 앞의 `write`를 마치고 더 보내지 않는다고 알려요. 받기는 계속할 수 있어요. */
  end(): Promise<void>;
  /** 닫아요. 기다리던 `read`와 `write`는 오류로 끝나요. 여러 번 불러도 돼요. */
  close(): void;
  /** `close`를 불렀으면 `true`예요. */
  readonly closed: boolean;
  /** `for await`로 끝까지 읽어요. 중간에 나가면(`break`, `return`, 오류) 연결을 닫아요. */
  [Symbol.asyncIterator](): AsyncIterableIterator<Uint8Array>;
}

/** 서버와 연결한 소켓이에요. `baton.socket.connect`로만 만들어요. 다 쓰면 꼭 `close`하세요. */
interface Socket extends IpcConnection {
  /** 평문 연결을 암호화 연결로 바꿔요. 읽거나 보내는 중에는 부를 수 없어요. */
  startTls(options?: TlsOptions): Promise<void>;
}

/** `socket` 권한이 필요해요. */
interface BatonSocket {
  /**
   * 서버에 TCP로 연결해요. extension.json의 `socket` 권한에 적은 주소이거나 사용자가 허락한 주소여야 해요.
   * 소켓은 {@link BatonIpc}의 연결과 합쳐 한 번에 16개까지예요.
   */
  connect(options: SocketOptions): Promise<Socket>;
}

/** Baton이 아는, 이 컴퓨터의 앱 이름이에요. */
type IpcApp = "discord";

/** `baton.ipc.connect`의 설정이에요. */
interface IpcOptions {
  /** 연결을 기다릴 최대 시간(밀리초)이에요. 기본값은 30,000이고 최대 120,000이에요. */
  timeout?: number;
  /** 연결하는 동안 취소할 때 써요. 연결한 뒤에는 아무 일도 하지 않아요. */
  signal?: AbortSignal | null;
}

/** `ipc` 권한이 필요해요. */
interface BatonIpc {
  /**
   * 이 컴퓨터에 켜진 앱과 연결해요. extension.json의 `ipc` 권한에 적은 앱이어야 해요.
   * 어디로 연결할지는 Baton이 정해요. 앱이 꺼져 있으면 오류예요.
   * 열어 둔 연결은 소켓과 합쳐 한 번에 16개까지예요.
   */
  connect(app: IpcApp, options?: IpcOptions): Promise<IpcConnection>;
}

/** 서버가 보여줄 폴더예요. */
interface ServerFiles {
  /** 열린 폴더부터 `/`로 나눠 적은 폴더의 경로예요. 폴더 전체는 `""`예요. */
  dir: string;
  /** 없는 주소를 `Accept`에 `text/html`이 있는 `GET`, `HEAD`로 열면 대신 보낼, `dir` 안의 파일이에요. 예: `"index.html"`. */
  fallback?: string;
}

/** `baton.server.start`의 설정이에요. `files`와 `fetch` 중 하나는 있어야 해요. */
interface ServerOptions {
  /** 1024~65535의 정수예요. 없으면 비어 있는 포트를 써요. */
  port?: number;
  /** 보여줄 폴더예요. 글로 적으면 `dir`이에요. `files.read` 권한으로 읽을 수 있는 파일만 나가요. */
  files?: string | ServerFiles;
  /**
   * 요청에 답하는 함수예요. `null`(또는 `undefined`)을 주면 "내 것이 아님"이에요.
   * 오류를 던지면 상대는 500을 받아요. `GET`과 `HEAD`는 파일이 없을 때만 불러요.
   */
  fetch?: (request: Request) => Response | null | undefined | Promise<Response | null | undefined>;
}

/** 이 컴퓨터에서만 접속할 수 있는 웹 서버예요. `baton.server.start`로만 만들어요. */
interface Server {
  /** `"http://127.0.0.1:3000"`처럼 끝에 `/`가 없는 주소예요. */
  readonly url: string;
  readonly port: number;
  /** `close`를 불렀으면 `true`예요. */
  readonly closed: boolean;
  /** 서버를 닫아요. 여러 번 불러도 돼요. */
  close(): Promise<void>;
}

/** `server` 권한이 필요해요. */
interface BatonServer {
  /**
   * `127.0.0.1`에 웹 서버를 열어요. 확장마다 4개까지이고, 확장이 멈추면 모두 닫혀요.
   * 다른 기기와 다른 사이트의 요청은 거절해요.
   */
  start(options: ServerOptions): Promise<Server>;
}

/** Baton이 주는 모든 것이에요. 바꿀 수 없어요. 실패한 요청은 이유가 적힌 `Error`를 던져요. */
interface BatonApi {
  /** extension.json의 `contributes.code.api`와 같은 숫자예요. */
  readonly api: 1;
  /** Baton이 보여주는 언어예요(BCP 47, 예: `"ko"`). 언어 팩을 쓰지 않으면 `"en"`이고, 실행하는 동안 바뀌지 않아요. */
  readonly language: string;
  readonly workspace: BatonWorkspace;
  readonly views: BatonViews;
  readonly commands: BatonCommands;
  readonly storage: BatonStorage;
  readonly ui: BatonUi;
  readonly editor: BatonEditor;
  readonly files: BatonFiles;
  readonly git: BatonGit;
  readonly history: BatonHistory;
  readonly secrets: BatonSecrets;
  readonly socket: BatonSocket;
  readonly server: BatonServer;
  readonly ipc: BatonIpc;
}

/** 확장 페이지의 "기록"에 남겨요. 마지막 200개가 보이고, 하나에 1,000자까지 한 줄로 나와요. */
interface BatonConsole {
  log(...values: unknown[]): void;
  /** `log`와 같아요. */
  info(...values: unknown[]): void;
  /** `log`와 같아요. */
  debug(...values: unknown[]): void;
  warn(...values: unknown[]): void;
  error(...values: unknown[]): void;
}

declare const baton: BatonApi;
declare const console: BatonConsole;

/** `delay`밀리초 뒤에 한 번 불러요. 타이머는 한꺼번에 1,024개까지예요. */
declare function setTimeout<Args extends unknown[]>(run: (...args: Args) => void, delay?: number, ...args: Args): number;
declare function clearTimeout(id: number | undefined): void;
/** `delay`밀리초마다 불러요. 타이머는 한꺼번에 1,024개까지예요. */
declare function setInterval<Args extends unknown[]>(run: (...args: Args) => void, delay?: number, ...args: Args): number;
declare function clearInterval(id: number | undefined): void;
/** 지금 하던 일이 끝나면 바로 불러요. */
declare function queueMicrotask(run: () => void): void;

/** 바이트 배열이나 그 보기예요. */
type BufferSource = ArrayBufferView | ArrayBuffer;

/** `Headers`를 만들 때 넘길 수 있는 값이에요. */
type HeadersInit = Headers | [string, string][] | Record<string, string>;

/** 요청이나 응답의 본문이에요. `FormData`와 `Blob`은 없어요. */
type BodyInit = string | URLSearchParams | BufferSource;

/** 리디렉션 처리 방식이에요. */
type RequestRedirect = "follow" | "error" | "manual";

/** 응답의 종류예요. */
type ResponseType = "default" | "error";

/** `fetch`와 `Request`에 넘길 주소나 요청이에요. */
type RequestInfo = string | URL | Request;

/** `Request`를 만들 때의 설정이에요. */
interface RequestInit {
  /** HTTP 메서드예요. 기본값은 `"GET"`이에요. */
  method?: string;
  /** 요청 헤더예요. 비밀번호는 `"Bearer {{secret:이름}}"`처럼 적을 수 있어요. */
  headers?: HeadersInit;
  /** 요청 본문이에요. `GET`과 `HEAD`에는 넣을 수 없어요. */
  body?: BodyInit | null;
  /** 다른 주소로 넘기는 응답(3xx)을 따라갈지, 오류로 볼지(`"error"`), 그 응답을 그대로 받을지(`"manual"`)예요. 기본값은 `"follow"`예요. */
  redirect?: RequestRedirect;
  /** 요청을 취소할 때 쓰는 신호예요. */
  signal?: AbortSignal | null;
}

/** `fetch`의 설정이에요. `timeout`만 Baton이 더한 항목이에요. */
interface FetchInit extends RequestInit {
  /** 최대 기다릴 시간(밀리초)이에요. 기본값은 30,000(30초), 최대 120,000(120초)이에요. */
  timeout?: number;
}

/** `Response`를 만들 때의 설정이에요. */
interface ResponseInit {
  /** 상태 코드예요. 200~599의 정수이고 기본값은 200이에요. */
  status?: number;
  /** 상태 문구예요. 기본값은 `""`예요. */
  statusText?: string;
  headers?: HeadersInit;
}

/** `AbortSignal`의 `"abort"` 이벤트예요. */
interface AbortEvent {
  readonly type: "abort";
  readonly target: AbortSignal;
  readonly currentTarget: AbortSignal;
  readonly bubbles: boolean;
  readonly cancelable: boolean;
  readonly defaultPrevented: boolean;
}

type AbortListener = ((event: AbortEvent) => void) | { handleEvent(event: AbortEvent): void };

interface AddEventListenerOptions {
  /** `true`면 한 번만 부르고 지워요. */
  once?: boolean;
  /** 이 신호가 취소되면 리스너를 지워요. */
  signal?: AbortSignal;
}

/** 웹 표준 오류예요. `AbortError`, `TimeoutError`, `InvalidCharacterError` 등에 쓰여요. */
declare class DOMException extends Error {
  constructor(message?: string, name?: string);
  /** 오류 이름에 맞는 예전 번호예요. 예: `AbortError`는 20, `TimeoutError`는 23, `InvalidCharacterError`는 5예요. */
  readonly code: number;
}

/** 작업이 취소되었는지 알려주는 신호예요. */
declare class AbortSignal {
  private constructor();
  /** 취소되었으면 `true`예요. */
  readonly aborted: boolean;
  /** 취소된 이유예요. 취소되기 전에는 `undefined`예요. */
  readonly reason: any;
  /** 취소될 때 불릴 함수예요. */
  onabort: ((event: AbortEvent) => void) | null;
  /** 이미 취소되었으면 `reason`을 던져요. */
  throwIfAborted(): void;
  addEventListener(type: "abort", listener: AbortListener | null, options?: AddEventListenerOptions): void;
  removeEventListener(type: "abort", listener: AbortListener | null): void;
  /** 이미 취소된 신호를 만들어요. */
  static abort(reason?: unknown): AbortSignal;
  /** `milliseconds`밀리초 뒤에 `TimeoutError`로 취소되는 신호를 만들어요. */
  static timeout(milliseconds: number): AbortSignal;
  /** 넘긴 신호 중 하나라도 취소되면 함께 취소되는 신호를 만들어요. */
  static any(signals: Iterable<AbortSignal>): AbortSignal;
}

/** `fetch` 같은 작업을 취소할 때 써요. */
declare class AbortController {
  constructor();
  readonly signal: AbortSignal;
  /** `signal`을 취소해요. `reason`을 주지 않으면 `AbortError`가 돼요. */
  abort(reason?: unknown): void;
}

/** HTTP 헤더 모음이에요. 이름은 대소문자를 구분하지 않고, 순회할 때는 이름순으로 나와요. */
declare class Headers {
  constructor(init?: HeadersInit);
  append(name: string, value: string): void;
  delete(name: string): void;
  get(name: string): string | null;
  /** `Set-Cookie` 헤더 값을 합치지 않고 목록으로 돌려줘요. */
  getSetCookie(): string[];
  has(name: string): boolean;
  set(name: string, value: string): void;
  entries(): IterableIterator<[string, string]>;
  keys(): IterableIterator<string>;
  values(): IterableIterator<string>;
  forEach(callback: (value: string, key: string, parent: Headers) => void, thisArg?: unknown): void;
  [Symbol.iterator](): IterableIterator<[string, string]>;
}

/** HTTP 요청이에요. */
declare class Request {
  constructor(input: RequestInfo, init?: RequestInit);
  readonly url: string;
  readonly method: string;
  readonly headers: Headers;
  readonly redirect: RequestRedirect;
  readonly signal: AbortSignal;
  /** 스트리밍은 없어 항상 `null`이에요. */
  readonly body: null;
  readonly bodyUsed: boolean;
  text(): Promise<string>;
  json(): Promise<any>;
  arrayBuffer(): Promise<ArrayBuffer>;
  bytes(): Promise<Uint8Array>;
  clone(): Request;
}

/** HTTP 응답이에요. */
declare class Response {
  constructor(body?: BodyInit | null, init?: ResponseInit);
  readonly type: ResponseType;
  readonly url: string;
  readonly redirected: boolean;
  readonly status: number;
  /** 상태 코드가 200~299면 `true`예요. */
  readonly ok: boolean;
  readonly statusText: string;
  readonly headers: Headers;
  /** 스트리밍은 없어 항상 `null`이에요. */
  readonly body: null;
  readonly bodyUsed: boolean;
  text(): Promise<string>;
  json(): Promise<any>;
  arrayBuffer(): Promise<ArrayBuffer>;
  bytes(): Promise<Uint8Array>;
  clone(): Response;
  /** JSON 응답을 만들어요. */
  static json(data: unknown, init?: ResponseInit): Response;
  /** 네트워크 오류 응답을 만들어요. */
  static error(): Response;
}

/** 주소의 쿼리(`?a=1&b=2`)를 다루는 객체예요. */
declare class URLSearchParams {
  constructor(init?: string | URLSearchParams | string[][] | Record<string, string>);
  /** 들어 있는 쌍의 개수예요. */
  readonly size: number;
  append(name: string, value: string): void;
  /** `value`를 주면 이름과 값이 모두 같은 것만 지워요. */
  delete(name: string, value?: string): void;
  get(name: string): string | null;
  getAll(name: string): string[];
  /** `value`를 주면 이름과 값이 모두 같은 것이 있는지 확인해요. */
  has(name: string, value?: string): boolean;
  set(name: string, value: string): void;
  /** 이름순으로 정렬해요. */
  sort(): void;
  toString(): string;
  entries(): IterableIterator<[string, string]>;
  keys(): IterableIterator<string>;
  values(): IterableIterator<string>;
  forEach(callback: (value: string, key: string, parent: URLSearchParams) => void, thisArg?: unknown): void;
  [Symbol.iterator](): IterableIterator<[string, string]>;
}

/** 웹 주소를 나누어 읽고 고치는 객체예요. */
declare class URL {
  constructor(url: string | URL, base?: string | URL);
  href: string;
  readonly origin: string;
  protocol: string;
  username: string;
  password: string;
  host: string;
  hostname: string;
  port: string;
  pathname: string;
  search: string;
  /** `search`와 양쪽으로 바로 이어져 있어요. */
  readonly searchParams: URLSearchParams;
  hash: string;
  toString(): string;
  toJSON(): string;
  /** 올바른 주소인지 확인해요. */
  static canParse(url: string | URL, base?: string | URL): boolean;
  /** 올바른 주소면 `URL`을, 아니면 `null`을 돌려줘요. */
  static parse(url: string | URL, base?: string | URL): URL | null;
}

interface TextEncoderEncodeIntoResult {
  /** 읽은 UTF-16 코드 단위 수예요. */
  read: number;
  /** 쓴 UTF-8 바이트 수예요. */
  written: number;
}

/** 글자를 UTF-8 바이트로 바꿔요. */
declare class TextEncoder {
  readonly encoding: "utf-8";
  encode(input?: string): Uint8Array;
  encodeInto(source: string, destination: Uint8Array): TextEncoderEncodeIntoResult;
}

interface TextDecoderOptions {
  /** `true`면 잘못된 UTF-8 바이트에서 `TypeError`를 던져요. 기본값은 `false`예요. */
  fatal?: boolean;
  /** `true`면 맨 앞의 UTF-8 BOM을 지우지 않아요. 기본값은 `false`예요. */
  ignoreBOM?: boolean;
}

interface TextDecodeOptions {
  /** `true`면 다음 조각이 이어질 것으로 보고 끝의 덜 온 바이트를 남겨 둬요. */
  stream?: boolean;
}

/** UTF-8 바이트를 글자로 바꿔요. UTF-8만 지원해요. */
declare class TextDecoder {
  constructor(label?: string, options?: TextDecoderOptions);
  readonly encoding: "utf-8";
  readonly fatal: boolean;
  readonly ignoreBOM: boolean;
  decode(input?: BufferSource, options?: TextDecodeOptions): string;
}

/**
 * HTTP 요청을 보내요. `http` 권한이 필요해요.
 * 본문은 보내기와 받기 모두 5 MB까지이고, 한 번에 6개까지 보낸 뒤 나머지는 순서대로 기다려요.
 * 실패하면 이유가 적힌 `TypeError`로 거절해요.
 */
declare function fetch(input: RequestInfo, init?: FetchInit): Promise<Response>;

/** Base64 글을 라틴-1 문자열로 풀어요. */
declare function atob(data: string): string;

/** 라틴-1 문자열을 Base64 글로 바꿔요. */
declare function btoa(data: string): string;
