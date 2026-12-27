// Baton 코드 확장이 쓸 수 있는 전역(baton, console, 타이머)의 타입이에요. api 1.
//
// 이 파일은 편집기의 자동 완성과 검사에만 쓰이고, 실행되지 않아요. 고치지 마세요.
// - 표준 JavaScript(ES2023)와 여기 적힌 것만 있어요. DOM, Node.js, fetch, import, require는 없어요.
// - 파일, Git, 수정 기록, 지금 연 파일은 extension.json에 권한을 적고 사용자가 허락해야 쓸 수 있어요.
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

/** Baton이 주는 모든 것이에요. 바꿀 수 없어요. 실패한 요청은 이유가 적힌 `Error`를 던져요. */
interface BatonApi {
  /** extension.json의 `contributes.code.api`와 같은 숫자예요. */
  readonly api: 1;
  readonly workspace: BatonWorkspace;
  readonly views: BatonViews;
  readonly commands: BatonCommands;
  readonly storage: BatonStorage;
  readonly ui: BatonUi;
  readonly editor: BatonEditor;
  readonly files: BatonFiles;
  readonly git: BatonGit;
  readonly history: BatonHistory;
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
