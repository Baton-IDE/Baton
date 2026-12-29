//! Chat links and images: safe URL/path/line parsing, async local image loading, and Markdown
//! image plugins. Remote images are never fetched automatically; UNC paths and remote `file://host`
//! URLs are refused on every platform.

use std::{
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{
    AnyElement, App, Asset, ElementId, Image, ImageCacheError, ImageFormat, ImageSource,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, RenderImage, SharedString,
    SharedUri, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, img, px,
};
use gpui_component::{
    Icon, h_flex,
    notification::Notification,
    text::{
        MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
        markdown_ast::Node,
    },
};
use gpui_kit_assets::IconName;

use crate::{
    chat_tool::relative_to,
    code::{Doc, Place},
    theme::{text, tokens},
    toast,
};

/// Maximum local image file size loaded into chat or tool previews (20 MiB).
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// Maximum displayed height of a local image inside a chat message.
pub const MAX_IMAGE_HEIGHT: f32 = 420.;
/// Most pixels kept of a still picture, see [`shrink`].
const MAX_KEPT: (f32, f32) = (1600., 2. * MAX_IMAGE_HEIGHT);
/// Maximum displayed size of a local image preview inside tool details.
pub const TOOL_IMAGE_MAX_W: f32 = 360.;
pub const TOOL_IMAGE_MAX_H: f32 = 220.;
/// Maximum characters shown for alt text in remote/fallback image pills.
const MAX_ALT_CHARS: usize = 80;

/// Schemes that must never be treated as local file paths or opened automatically.
const BLOCKED_SCHEMES: &[&str] = &[
    "javascript",
    "vbscript",
    "data",
    "blob",
    "about",
    "tel",
    "ftp",
    "ftps",
    "ssh",
    "smb",
    "baton",
    "vscode",
    "cursor",
    "chrome",
    "edge",
    "file",
];

/// Opens a file of the chat's folder in the editor.
pub type OpenFile = Arc<dyn Fn(Doc, Option<Place>, &mut App) + Send + Sync>;
/// Told about a picture that is still being read.
pub type ImagePending = Arc<dyn Fn(LocalImageKey, &mut App) + Send + Sync>;

// ---- pure URL / path / line parsing ----

/// Whether `raw` is a UNC / network share or Windows device path (`\\host\…`, `//host/…`, mixed ones too).
/// Refused on every platform so Windows never touches SMB shares (which leak credentials).
pub fn is_unc_path(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 2 && matches!(b[0], b'/' | b'\\') && matches!(b[1], b'/' | b'\\')
}

/// Whether `raw` begins with a Windows drive prefix (`C:/…` or `C:\…`).
pub fn is_windows_abs(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\')
}

/// Whether `raw` is a local absolute path (Unix `/…` or Windows `C:/…`, never UNC `//…`).
pub fn is_abs_path(raw: &str) -> bool {
    (raw.starts_with('/') && !raw.starts_with("//")) || is_windows_abs(raw)
}

/// Percent-decodes `%XX` sequences as UTF-8, leaving literal `%` intact if not followed by two
/// hex digits. Returns `None` if a NUL byte is present.
pub fn percent_decode(raw: &str) -> Option<String> {
    if raw.contains('\0') {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            let decoded = (hi << 4) | lo;
            if decoded == 0 {
                return None;
            }
            out.push(decoded);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn has_scheme_ci(raw: &str, prefix: &str) -> bool {
    raw.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Returns the RFC 3986 scheme before `:` if `raw` begins with `<scheme>:` (no path separators
/// before the colon and not a single-letter Windows drive prefix).
fn leading_scheme(raw: &str) -> Option<&str> {
    let colon = raw.find(':')?;
    if colon < 2 {
        return None;
    }
    let head = &raw[..colon];
    let mut chars = head.bytes();
    if !chars.next().is_some_and(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')).then_some(head)
}

/// Parses `#L10`, `#L10-L20`, `#L10C5`, `#L10:5`, or `#10` (case-insensitive) into a 1-based `Place`.
pub fn parse_line_fragment(fragment: &str) -> Option<Place> {
    let f = fragment.trim();
    if f.is_empty() {
        return None;
    }
    let rest = f.strip_prefix(['L', 'l']).unwrap_or(f);
    let digits_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_end == 0 {
        return None;
    }
    let line: usize = rest[..digits_end].parse().ok()?;
    if line == 0 {
        return None;
    }
    let tail = &rest[digits_end..];
    if tail.is_empty() {
        return Some(Place { line, column: 1 });
    }
    // `#L10-L20` or `#L10-20`
    if let Some(after_dash) = tail.strip_prefix('-') {
        let end_digits = after_dash.strip_prefix(['L', 'l']).unwrap_or(after_dash);
        if !end_digits.is_empty() && end_digits.bytes().all(|b| b.is_ascii_digit()) {
            return Some(Place { line, column: 1 });
        }
        return None;
    }
    // `#L10C5` or `#L10:5`
    if let Some(after_col) = tail.strip_prefix(['C', 'c', ':']) {
        let col_end = after_col.bytes().take_while(|b| b.is_ascii_digit()).count();
        if col_end > 0 {
            let col: usize = after_col[..col_end].parse().ok()?;
            let col_tail = &after_col[col_end..];
            if col_tail.is_empty() || col_tail.starts_with('-') {
                return Some(Place { line, column: col.max(1) });
            }
        }
    }
    None
}

/// Strips a trailing `:line` or `:line:col` suffix from `path`, without touching a Windows drive `C:`.
fn split_colon_line(path: &str) -> (&str, Option<Place>) {
    let min_colon = if is_windows_abs(path) { 2 } else { 0 };
    let Some(last) = path.rfind(':') else {
        return (path, None);
    };
    if last <= min_colon {
        return (path, None);
    }
    let tail = &path[last + 1..];
    if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
        return (path, None);
    }
    let Ok(num) = tail.parse::<usize>() else {
        return (path, None);
    };
    if num == 0 {
        return (path, None);
    }
    let before = &path[..last];
    if let Some(prev) = before.rfind(':')
        && prev > min_colon
    {
        let mid = &before[prev + 1..];
        if !mid.is_empty()
            && mid.bytes().all(|b| b.is_ascii_digit())
            && let Ok(line) = mid.parse::<usize>()
            && line > 0
        {
            return (&before[..prev], Some(Place { line, column: num }));
        }
    }
    (before, Some(Place { line: num, column: 1 }))
}

/// A parsed local file reference with an optional 1-based cursor location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalRef {
    pub path: String,
    pub place: Option<Place>,
}

/// Decodes a `file://` URL into a local path and optional line location.
/// Refuses non-localhost hosts (which map to SMB/UNC on Windows) and NUL bytes.
pub fn decode_file_url(raw: &str) -> Option<LocalRef> {
    if !has_scheme_ci(raw, "file://") || raw.contains('\0') {
        return None;
    }
    // Extract raw fragment before `url::Url` normalizes it, and reject UNC-like hosts.
    let parsed = url::Url::parse(raw).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    if let Some(host) = parsed.host_str()
        && !host.is_empty()
        && !host.eq_ignore_ascii_case("localhost")
    {
        return None;
    }
    let decoded = percent_decode(parsed.path())?;
    // `file:///C:/dir/a.rs` -> `C:/dir/a.rs` (also handles `file:///c%3A/dir/a.rs`).
    let path = if decoded.starts_with('/') && is_windows_abs(&decoded[1..]) {
        decoded[1..].to_owned()
    } else {
        decoded
    };
    if path.is_empty() || is_unc_path(&path) || path.starts_with(r"/\\") || path.starts_with('\\') {
        return None;
    }
    let place = parsed.fragment().and_then(parse_line_fragment);
    let (path, place) = if place.is_some() {
        (path, place)
    } else {
        let (clean, colon_place) = split_colon_line(&path);
        (clean.to_owned(), colon_place)
    };
    if path.is_empty() || is_unc_path(&path) {
        return None;
    }
    Some(LocalRef { path, place })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedLink {
    External(String),
    Local(LocalRef),
    Blocked,
}

/// Classifies a Markdown link target into an external URL, a local file reference, or blocked.
pub fn parse_link(raw: &str) -> ParsedLink {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') || raw.contains('\0') {
        return ParsedLink::Blocked;
    }
    if has_scheme_ci(raw, "https://") || has_scheme_ci(raw, "http://") || has_scheme_ci(raw, "mailto:") {
        return ParsedLink::External(raw.to_owned());
    }
    if has_scheme_ci(raw, "file://") {
        return match decode_file_url(raw) {
            Some(local) => ParsedLink::Local(local),
            None => ParsedLink::Blocked,
        };
    }
    if is_unc_path(raw) {
        return ParsedLink::Blocked;
    }
    if raw.contains("://") {
        return ParsedLink::Blocked;
    }
    if let Some(scheme) = leading_scheme(raw) {
        let after_colon = &raw[scheme.len() + 1..];
        let lower = scheme.to_ascii_lowercase();
        let is_line_only = !after_colon.is_empty()
            && after_colon.split(':').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
        if BLOCKED_SCHEMES.contains(&lower.as_str()) || !is_line_only {
            return ParsedLink::Blocked;
        }
    }

    let (without_frag, frag) = match raw.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (raw, None),
    };
    if without_frag.is_empty() {
        return ParsedLink::Blocked;
    }
    let Some(decoded) = percent_decode(without_frag) else {
        return ParsedLink::Blocked;
    };
    if decoded.is_empty() || is_unc_path(&decoded) {
        return ParsedLink::Blocked;
    }
    let frag_place = frag.and_then(parse_line_fragment);
    let (clean_path, place) = if frag_place.is_some() {
        (decoded, frag_place)
    } else {
        let (clean, colon_place) = split_colon_line(&decoded);
        (clean.to_owned(), colon_place)
    };
    if clean_path.is_empty() || is_unc_path(&clean_path) {
        return ParsedLink::Blocked;
    }
    ParsedLink::Local(LocalRef { path: clean_path, place })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedImage {
    Remote { url: String, host: Option<String> },
    Local(PathBuf),
    Blocked,
}

/// Classifies a Markdown image target into a remote URL (never auto-loaded), a resolved local path,
/// or blocked. Relative paths resolve against `cwd`.
pub fn parse_image_ref(raw: &str, cwd: &str) -> ParsedImage {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') || raw.contains('\0') {
        return ParsedImage::Blocked;
    }
    if has_scheme_ci(raw, "https://") || has_scheme_ci(raw, "http://") {
        let host = url::Url::parse(raw).ok().and_then(|u| u.host_str().map(str::to_owned));
        return ParsedImage::Remote { url: raw.to_owned(), host };
    }
    if has_scheme_ci(raw, "file://") {
        return match decode_file_url(raw) {
            Some(local) => ParsedImage::Local(PathBuf::from(local.path)),
            None => ParsedImage::Blocked,
        };
    }
    if is_unc_path(raw) || raw.contains("://") {
        return ParsedImage::Blocked;
    }
    if let Some(scheme) = leading_scheme(raw)
        && !scheme.contains('.')
    {
        return ParsedImage::Blocked;
    }
    let without_frag = raw.split_once('#').map_or(raw, |(p, _)| p);
    let Some(decoded) = percent_decode(without_frag) else {
        return ParsedImage::Blocked;
    };
    if decoded.is_empty() || is_unc_path(&decoded) {
        return ParsedImage::Blocked;
    }
    if is_abs_path(&decoded) {
        ParsedImage::Local(PathBuf::from(decoded))
    } else if !cwd.is_empty() {
        ParsedImage::Local(Path::new(cwd).join(decoded))
    } else {
        ParsedImage::Blocked
    }
}

/// Whether `path` has a supported image file extension (PNG, JPEG, WebP, GIF, SVG).
pub fn is_supported_image_ext(path: &str) -> bool {
    let path = path.split_once('#').map_or(path, |(p, _)| p);
    let path = path.split_once('?').map_or(path, |(p, _)| p);
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg"
    )
}

/// Whether a MIME type names a supported image format.
pub fn is_supported_image_mime(mime: &str) -> bool {
    let mime = mime.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif" | "image/svg+xml"
    )
}

/// Detects one of the five supported formats (PNG, JPEG, WebP, GIF, SVG) from file bytes.
pub fn detect_image_format(bytes: &[u8], path: &Path) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(ImageFormat::Jpeg);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(ImageFormat::Gif);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormat::Webp);
    }
    let is_svg_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    if is_svg_ext || looks_like_svg(bytes) {
        return looks_like_svg(bytes).then_some(ImageFormat::Svg);
    }
    None
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let prefix = &bytes[..bytes.len().min(4096)];
    let Ok(text) = std::str::from_utf8(prefix) else {
        return false;
    };
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("<svg")
        || ((lower.starts_with("<?xml") || lower.starts_with("<!--") || lower.starts_with("<!doctype svg"))
            && lower.contains("<svg"))
}

/// Scales `(orig_w, orig_h)` to fit within `(max_w, max_h)` without upscaling, preserving aspect ratio.
pub fn fit_image_size(orig_w: f32, orig_h: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    if orig_w <= 0. || orig_h <= 0. || max_w <= 0. || max_h <= 0. {
        return (0., 0.);
    }
    let scale = (max_w / orig_w).min(max_h / orig_h).min(1.0);
    ((orig_w * scale).round().max(1.), (orig_h * scale).round().max(1.))
}

fn clean_alt(alt: &str) -> String {
    let compact = alt.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() > MAX_ALT_CHARS {
        format!("{}…", compact.chars().take(MAX_ALT_CHARS - 1).collect::<String>())
    } else {
        compact
    }
}

/// Display text for a remote image link (alt text + host).
pub fn remote_image_label(alt: &str, host: Option<&str>) -> SharedString {
    let alt = clean_alt(alt);
    let base = if alt.is_empty() { t!("Image").to_owned() } else { alt };
    match host.filter(|h| !h.is_empty()) {
        Some(host) => format!("{base} ({host})").into(),
        None => base.into(),
    }
}

/// Extracts the file name component from a raw path or URL for error/fallback labels.
pub fn file_name_from_ref(raw: &str) -> String {
    let raw = raw.trim();
    let stripped = match parse_link(raw) {
        ParsedLink::Local(local) => local.path,
        _ => raw.split_once('#').map_or(raw, |(p, _)| p).to_owned(),
    };
    let name = stripped.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if name.is_empty() { raw.to_owned() } else { name.to_owned() }
}

/// Display text for a missing, broken, or blocked local image (alt text and file name).
pub fn broken_image_label(alt: &str, raw_url: &str) -> SharedString {
    let alt = clean_alt(alt);
    let name = file_name_from_ref(raw_url);
    match (alt.is_empty(), name.is_empty()) {
        (true, true) => t!("Image").into(),
        (true, false) => name.into(),
        (false, true) => alt.into(),
        (false, false) if alt.eq_ignore_ascii_case(&name) => alt.into(),
        (false, false) => format!("{alt} ({name})").into(),
    }
}

/// Pure lexical check for whether a tool `location` or `resource_link` URI refers to a file inside
/// `root` (no `..`, no UNC, no remote schemes). Symlink containment is additionally verified on the
/// background thread when the image is loaded.
pub fn lexical_inside_root(root: &str, raw: &str) -> Option<(PathBuf, String)> {
    if root.is_empty() {
        return None;
    }
    let ParsedLink::Local(local) = parse_link(raw) else {
        return None;
    };
    let rel = if is_abs_path(&local.path) {
        relative_to(root, &local.path)?
    } else {
        let normal = local.path.replace('\\', "/");
        let parts: Vec<&str> = normal.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        if parts.is_empty() || parts.contains(&"..") {
            return None;
        }
        parts.join("/")
    };
    Some((Path::new(root).join(&rel), rel))
}

/// Resolves a CommonMark link reference definition `[id]: dest` inside `source`.
pub fn resolve_markdown_definition(source: &str, identifier: &str) -> Option<String> {
    let target = normalize_ref_label(identifier);
    if target.is_empty() {
        return None;
    }
    for line in source.lines() {
        let trimmed = line.trim_start();
        let Some(after_open) = trimmed.strip_prefix('[') else { continue };
        let Some((label, rest)) = after_open.split_once("]:") else { continue };
        if normalize_ref_label(label) != target {
            continue;
        }
        let rest = rest.trim();
        if rest.is_empty() {
            continue;
        }
        let dest = if let Some(inner) = rest.strip_prefix('<') {
            inner.split_once('>').map(|(d, _)| d)?
        } else {
            rest.split_whitespace().next()?
        };
        if !dest.is_empty() {
            return Some(dest.to_owned());
        }
    }
    None
}

fn normalize_ref_label(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

/// Strips Windows `\\?\` verbatim prefixes so paths handed to Explorer or compared stay clean.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && !rest.starts_with("UNC\\")
    {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

// ---- filesystem resolution for clicks ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkAction {
    OpenUrl(String),
    OpenEditor { rel: String, place: Option<Place> },
    /// A picture the editor can't show: opened in the system's viewer.
    OpenPicture(PathBuf),
    Reveal(PathBuf),
    Missing(String),
    Ignore,
}

/// `path` as it really leads, if that is a picture other than SVG, which the editor shows as text. Goes by the
/// ending of the real file: the system chooses the app by it, and must never run something.
fn picture_file(path: &Path) -> Option<PathBuf> {
    let real = strip_verbatim_prefix(&fs::canonicalize(path).ok()?);
    let name = real.to_string_lossy();
    let endings = ["png", "jpg", "jpeg", "webp", "gif"];
    let is_picture = real.extension().is_some_and(|ext| endings.iter().any(|e| ext.eq_ignore_ascii_case(e)));
    (is_picture && !is_unc_path(&name) && real.is_file()).then_some(real)
}

/// Resolves what clicking a link (or local image) in a chat with working folder `cwd` should do.
pub fn resolve_link_action(cwd: &str, raw: &str) -> LinkAction {
    match parse_link(raw) {
        ParsedLink::Blocked => LinkAction::Ignore,
        ParsedLink::External(url) => LinkAction::OpenUrl(url),
        ParsedLink::Local(local) => {
            let candidate = if is_abs_path(&local.path) {
                PathBuf::from(&local.path)
            } else if !cwd.is_empty() {
                Path::new(cwd).join(&local.path)
            } else {
                return LinkAction::Missing(file_name_from_ref(raw));
            };
            let Ok(canon_file) = fs::canonicalize(&candidate) else {
                return LinkAction::Missing(file_name_from_ref(raw));
            };
            let clean_canon = strip_verbatim_prefix(&canon_file);
            if is_unc_path(&clean_canon.to_string_lossy()) {
                return LinkAction::Ignore;
            }
            if !canon_file.is_file() {
                return LinkAction::Reveal(clean_canon);
            }
            if let Some(picture) = picture_file(&canon_file) {
                return LinkAction::OpenPicture(picture);
            }
            // Only open in the editor when the canonical target is strictly inside `cwd`
            // (refuses escaping symlinks and `..` escapes).
            if !cwd.is_empty()
                && let Ok(canon_root) = fs::canonicalize(cwd)
                && let Ok(rel_path) = canon_file.strip_prefix(&canon_root)
            {
                let rel: Vec<String> = rel_path
                    .components()
                    .filter_map(|c| match c {
                        std::path::Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
                        _ => None,
                    })
                    .collect();
                if !rel.is_empty() {
                    return LinkAction::OpenEditor { rel: rel.join("/"), place: local.place };
                }
            }
            LinkAction::Reveal(clean_canon)
        }
    }
}

/// Executes a click on a chat link or local image.
pub fn activate_link(
    cwd: &str,
    raw: &str,
    open_editor: impl FnOnce(Doc, Option<Place>, &mut App),
    window: &mut Window,
    cx: &mut App,
) {
    match resolve_link_action(cwd, raw) {
        LinkAction::OpenUrl(url) => cx.open_url(&url),
        LinkAction::OpenEditor { rel, place } => open_editor(Doc::file(rel), place, cx),
        LinkAction::OpenPicture(path) => cx.open_with_system(&path),
        LinkAction::Reveal(path) => cx.reveal_path(&path),
        LinkAction::Missing(name) => {
            toast::push(window, Notification::warning(t!("Couldn't find “{name}”.", name)), cx);
        }
        LinkAction::Ignore => {}
    }
}

// ---- async local image loader (gpui::Asset) ----

/// Cache key for [`LocalImageAsset`]. When `allowed_root` is set, the loader verifies on the
/// background thread that the canonical file stays within that folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalImageKey {
    pub path: PathBuf,
    pub allowed_root: Option<PathBuf>,
    /// The item of the chat it is shown in. A file is read once per item: an agent that draws a chart
    /// again under the same name gets the new one shown in its new answer.
    pub item: usize,
}

impl LocalImageKey {
    pub fn any(path: PathBuf, item: usize) -> Self {
        Self { path, allowed_root: None, item }
    }

    pub fn within(path: PathBuf, root: PathBuf, item: usize) -> Self {
        Self { path, allowed_root: Some(root), item }
    }
}

/// Asynchronous GPUI asset loader for local PNG, JPEG, WebP, GIF, and SVG files up to 20 MiB.
pub enum LocalImageAsset {}

impl Asset for LocalImageAsset {
    type Source = LocalImageKey;
    type Output = Result<Arc<RenderImage>, SharedString>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let svg_renderer = cx.svg_renderer();
        async move {
            if is_unc_path(&source.path.to_string_lossy()) {
                return Err("blocked path".into());
            }
            let path = if let Some(root) = &source.allowed_root {
                let canon_root = fs::canonicalize(root).map_err(|e| SharedString::from(e.to_string()))?;
                let canon_file = fs::canonicalize(&source.path).map_err(|e| SharedString::from(e.to_string()))?;
                if !canon_file.starts_with(&canon_root) {
                    return Err("outside working folder".into());
                }
                canon_file
            } else {
                source.path
            };
            let meta = fs::metadata(&path).map_err(|e| SharedString::from(e.to_string()))?;
            if !meta.is_file() {
                return Err("not a file".into());
            }
            if meta.len() > MAX_IMAGE_BYTES {
                return Err("image too large".into());
            }
            let file = fs::File::open(&path).map_err(|e| SharedString::from(e.to_string()))?;
            let mut bytes = Vec::with_capacity(meta.len().min(MAX_IMAGE_BYTES) as usize);
            file.take(MAX_IMAGE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| SharedString::from(e.to_string()))?;
            if bytes.len() as u64 > MAX_IMAGE_BYTES {
                return Err("image too large".into());
            }
            let format = detect_image_format(&bytes, &path)
                .ok_or_else(|| SharedString::from("unsupported image format"))?;
            Image::from_bytes(format, bytes)
                .to_image_data(svg_renderer)
                .map(shrink)
                .map_err(|e| SharedString::from(e.to_string()))
        }
    }
}

/// What is kept of a big still picture: enough for its largest size on a screen with two pixels per point.
/// Loaded pictures stay in memory, and one of 4000×3000 pixels would take 48 MB.
fn shrink(picture: Arc<RenderImage>) -> Arc<RenderImage> {
    let size = picture.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    let (w, h) = fit_image_size(width as f32, height as f32, MAX_KEPT.0, MAX_KEPT.1);
    if picture.frame_count() != 1 || (w as u32, h as u32) == (width, height) {
        return picture;
    }
    let pixels = picture.as_bytes(0).and_then(|bytes| image::RgbaImage::from_raw(width, height, bytes.to_vec()));
    let Some(pixels) = pixels else { return picture };
    let small = image::imageops::thumbnail(&pixels, w as u32, h as u32);
    Arc::new(RenderImage::new(vec![image::Frame::new(small)]))
}

/// Fetches or starts loading a local image asynchronously without blocking the main thread.
pub fn load_local_image(
    key: &LocalImageKey,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, SharedString>> {
    window.use_asset::<LocalImageAsset>(key, cx)
}

/// Returns whether a local image load has finished (successfully or with an error).
pub fn is_local_image_settled(key: &LocalImageKey, window: &mut Window, cx: &mut App) -> bool {
    window.get_asset::<LocalImageAsset>(key, cx).is_some()
}

/// Security backstop for `TextView::image_source`: catches raw HTML `<img>` tags so remote URLs
/// and UNC paths can never trigger network/SMB requests, while local files use [`LocalImageAsset`].
pub fn local_image_source(cwd: String, item: usize) -> impl Fn(&SharedUri) -> ImageSource + Send + Sync + 'static {
    move |uri: &SharedUri| match parse_image_ref(uri.as_ref(), &cwd) {
        ParsedImage::Local(path) => {
            let key = LocalImageKey::any(path, item);
            ImageSource::from(move |window: &mut Window, cx: &mut App| {
                load_local_image(&key, window, cx)
                    .map(|res| res.map_err(ImageCacheError::Asset))
            })
        }
        ParsedImage::Remote { .. } | ParsedImage::Blocked => {
            ImageSource::from(|_: &mut Window, _: &mut App| {
                Some(Err(ImageCacheError::Asset("images are not loaded from remote or blocked sources".into())))
            })
        }
    }
}

// ---- Markdown image plugins ----

/// Callbacks and sizing context handed to [`chat_markdown_extensions`].
#[derive(Clone)]
pub struct ChatMarkdownHooks {
    pub cwd: SharedString,
    /// How wide the text was drawn last, 0 before that.
    pub width: f32,
    /// The item of the chat the text belongs to.
    pub item: usize,
    pub on_open: OpenFile,
    pub on_pending: Option<ImagePending>,
    pub max_width: f32,
    pub max_height: f32,
}

#[derive(Clone, Debug)]
struct ChatImageData {
    alt: String,
    url: String,
    link_url: Option<String>,
    id_seed: usize,
}

fn extract_image_node(node: &Node, source: &str) -> Option<(String, String)> {
    match node {
        Node::Image(image) => Some((image.alt.clone(), image.url.clone())),
        Node::ImageReference(image) => {
            let url = resolve_markdown_definition(source, &image.identifier)?;
            Some((image.alt.clone(), url))
        }
        _ => None,
    }
}

fn image_plain_label(alt: &str, url: &str) -> SharedString {
    if has_scheme_ci(url.trim(), "http://") || has_scheme_ci(url.trim(), "https://") {
        let host = url::Url::parse(url.trim()).ok().and_then(|u| u.host_str().map(str::to_owned));
        remote_image_label(alt, host.as_deref())
    } else {
        broken_image_label(alt, url)
    }
}

fn render_chat_image(
    data: &ChatImageData,
    hooks: &ChatMarkdownHooks,
    block: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = tokens(cx);
    let cwd = hooks.cwd.to_string();
    let click_target = data.link_url.clone().unwrap_or_else(|| data.url.clone());

    match parse_image_ref(&data.url, &cwd) {
        ParsedImage::Remote { url, host } => {
            let label = remote_image_label(&data.alt, host.as_deref());
            let open_url = data.link_url.clone().unwrap_or(url);
            let on_open = hooks.on_open.clone();
            let chip = h_flex()
                .id(("chat-remote-img", data.id_seed))
                .items_center()
                .gap(px(5.))
                .px(px(8.))
                .py(px(2.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.border)
                .bg(t.surface_2)
                .text_size(text(13.))
                .text_color(t.accent)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.underline())
                .child(Icon::new(IconName::Globe).size(px(13.)).flex_none())
                .child(label)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let on_open = on_open.clone();
                    activate_link(&cwd, &open_url, move |doc, place, cx| on_open(doc, place, cx), window, cx);
                });
            if block {
                h_flex().w_full().py(px(2.)).child(chip).into_any_element()
            } else {
                chip.into_any_element()
            }
        }
        ParsedImage::Local(path) => {
            let key = LocalImageKey::any(path, hooks.item);
            let on_open = hooks.on_open.clone();
            match load_local_image(&key, window, cx) {
                Some(Ok(render_image)) => {
                    let dim = render_image.size(0);
                    let view_w = hooks.width;
                    let fallback_w = hooks.max_width.min((window.viewport_size().width.as_f32() - 56.).max(160.));
                    let max_w = if view_w > 1. { view_w.min(hooks.max_width) } else { fallback_w };
                    let (w, h) = fit_image_size(dim.width.0 as f32, dim.height.0 as f32, max_w, hooks.max_height);
                    let box_el = div()
                        .id(("chat-local-img", data.id_seed))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.border)
                        .overflow_hidden()
                        .max_w_full()
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let on_open = on_open.clone();
                            activate_link(
                                &cwd,
                                &click_target,
                                move |doc, place, cx| on_open(doc, place, cx),
                                window,
                                cx,
                            );
                        })
                        .child(
                            img(ImageSource::Render(render_image))
                                .w(px(w))
                                .h(px(h))
                                .max_w_full()
                                .rounded(px(7.))
                                .object_fit(ObjectFit::Contain),
                        );
                    if block {
                        h_flex().w_full().py(px(4.)).child(box_el).into_any_element()
                    } else {
                        box_el.into_any_element()
                    }
                }
                None => {
                    if let Some(on_pending) = hooks.on_pending.clone() {
                        let pending_key = key.clone();
                        cx.defer(move |cx| on_pending(pending_key, cx));
                    }
                    let label = broken_image_label(&data.alt, &data.url);
                    let pill = h_flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface_2)
                        .text_size(text(12.5))
                        .text_color(t.muted)
                        .whitespace_nowrap()
                        .child(Icon::new(IconName::Image).size(px(13.)).flex_none())
                        .child(label);
                    if block {
                        h_flex().w_full().py(px(2.)).child(pill).into_any_element()
                    } else {
                        pill.into_any_element()
                    }
                }
                Some(Err(_)) => {
                    let label = broken_image_label(&data.alt, &data.url);
                    let pill = h_flex()
                        .id(("chat-broken-img", data.id_seed))
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface_2)
                        .text_size(text(12.5))
                        .text_color(t.muted)
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .child(Icon::new(IconName::Image).size(px(13.)).flex_none())
                        .child(label)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let on_open = on_open.clone();
                            activate_link(
                                &cwd,
                                &click_target,
                                move |doc, place, cx| on_open(doc, place, cx),
                                window,
                                cx,
                            );
                        });
                    if block {
                        h_flex().w_full().py(px(2.)).child(pill).into_any_element()
                    } else {
                        pill.into_any_element()
                    }
                }
            }
        }
        ParsedImage::Blocked => {
            let label = broken_image_label(&data.alt, &data.url);
            let pill = h_flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(t.border)
                .bg(t.surface_2)
                .text_size(text(12.5))
                .text_color(t.muted)
                .whitespace_nowrap()
                .child(Icon::new(IconName::Image).size(px(13.)).flex_none())
                .child(label);
            if block {
                h_flex().w_full().py(px(2.)).child(pill).into_any_element()
            } else {
                pill.into_any_element()
            }
        }
    }
}

struct ChatBlockImagePlugin(ChatMarkdownHooks);

impl MarkdownPlugin for ChatBlockImagePlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "chat-block-image"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Paragraph(para) = node else { return None };
        if para.children.len() != 1 {
            return None;
        }
        let id_seed = para.position.as_ref().map_or(0, |p| cx.offset() + p.start.offset);
        let (alt, url, link_url) = match &para.children[0] {
            Node::Link(link) if link.children.len() == 1 => {
                let (alt, url) = extract_image_node(&link.children[0], cx.source())?;
                (alt, url, Some(link.url.clone()))
            }
            only => {
                let (alt, url) = extract_image_node(only, cx.source())?;
                (alt, url, None)
            }
        };
        let label = image_plain_label(&alt, &url);
        let data = ChatImageData { alt, url, link_url, id_seed };
        Some(MarkdownNode::new(self.name(), data).text(label))
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        match node.data::<ChatImageData>() {
            Some(data) => render_chat_image(data, &self.0, true, window, cx),
            None => div().child(node.as_text().to_owned()).into_any_element(),
        }
    }
}

struct ChatInlineImagePlugin(ChatMarkdownHooks);

impl MarkdownPlugin for ChatInlineImagePlugin {
    fn name(&self) -> &str {
        "chat-inline-image"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let (alt, url, link_url) = match node {
            Node::Link(link) if link.children.len() == 1 => {
                let (alt, url) = extract_image_node(&link.children[0], cx.source())?;
                (alt, url, Some(link.url.clone()))
            }
            _ => {
                let (alt, url) = extract_image_node(node, cx.source())?;
                (alt, url, None)
            }
        };
        let id_seed = node.position().map_or(0, |p| cx.offset() + p.start.offset);
        let label = image_plain_label(&alt, &url);
        let data = ChatImageData { alt, url, link_url, id_seed };
        Some(MarkdownNode::new(self.name(), data).text(label))
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        match node.data::<ChatImageData>() {
            Some(data) => render_chat_image(data, &self.0, false, window, cx),
            None => div().child(node.as_text().to_owned()).into_any_element(),
        }
    }
}

/// Builds the Markdown extensions used by chat views for safe local/remote image rendering.
pub fn chat_markdown_extensions(hooks: ChatMarkdownHooks) -> MarkdownExtensions {
    MarkdownExtensions::default()
        .plugin(ChatBlockImagePlugin(hooks.clone()))
        .plugin(ChatInlineImagePlugin(hooks))
}

/// Renders a small async local image preview for tool details (`resource_link` / image `location`).
#[derive(IntoElement)]
pub struct ToolLocalImage {
    id: ElementId,
    key: LocalImageKey,
    rel: String,
    label: SharedString,
    on_open: OpenFile,
    on_pending: Option<ImagePending>,
}

impl ToolLocalImage {
    pub fn new(
        id: impl Into<ElementId>,
        key: LocalImageKey,
        rel: String,
        label: SharedString,
        on_open: OpenFile,
        on_pending: Option<ImagePending>,
    ) -> Self {
        Self { id: id.into(), key, rel, label, on_open, on_pending }
    }
}

impl gpui::RenderOnce for ToolLocalImage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = tokens(cx);
        let rel = self.rel;
        let on_open = self.on_open;
        let path = self.key.path.clone();
        match load_local_image(&self.key, window, cx) {
            Some(Ok(render_image)) => {
                let dim = render_image.size(0);
                let (w, h) = fit_image_size(dim.width.0 as f32, dim.height.0 as f32, TOOL_IMAGE_MAX_W, TOOL_IMAGE_MAX_H);
                gpui_component::v_flex()
                    .my(px(6.))
                    .gap(px(4.))
                    .child(
                        div()
                            .id(self.id)
                            .max_w_full()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.border)
                            .bg(t.code_bg)
                            .p(px(4.))
                            .overflow_hidden()
                            .cursor_pointer()
                            .on_click(move |_, _, cx| match picture_file(&path) {
                                Some(picture) => cx.open_with_system(&picture),
                                None => on_open(Doc::file(rel.clone()), None, cx),
                            })
                            .child(
                                img(ImageSource::Render(render_image))
                                    .w(px(w))
                                    .h(px(h))
                                    .max_w_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(div().text_size(text(11.5)).text_color(t.muted).child(self.label))
                    .into_any_element()
            }
            None => {
                if let Some(on_pending) = self.on_pending {
                    let key = self.key;
                    cx.defer(move |cx| on_pending(key, cx));
                }
                h_flex()
                    .my(px(4.))
                    .items_center()
                    .gap(px(6.))
                    .text_size(text(12.))
                    .text_color(t.muted)
                    .child(Icon::new(IconName::Image).size(px(13.)).flex_none())
                    .child(self.label)
                    .into_any_element()
            }
            Some(Err(_)) => h_flex()
                .my(px(4.))
                .items_center()
                .gap(px(6.))
                .text_size(text(12.))
                .text_color(t.muted)
                .child(Icon::new(IconName::Image).size(px(13.)).flex_none())
                .child(self.label)
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn pictures_open_in_the_viewer_by_the_ending_of_the_real_file() {
        let dir = std::env::temp_dir().join(format!("baton-picture-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["a.PNG", "b.svg", "run.command"] {
            fs::write(dir.join(name), "x").unwrap();
        }
        let cwd = dir.to_string_lossy().into_owned();
        assert!(matches!(resolve_link_action(&cwd, "a.PNG"), LinkAction::OpenPicture(_)));
        assert!(matches!(resolve_link_action(&cwd, "b.svg"), LinkAction::OpenEditor { .. }));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("run.command"), dir.join("c.png")).unwrap();
            assert!(matches!(resolve_link_action(&cwd, "c.png"), LinkAction::OpenEditor { .. }));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mixed_slashes_are_network_paths_too() {
        for path in [r"\\host\a.png", "//host/a.png", r"/\host\a.png", r"\/host/a.png"] {
            assert!(is_unc_path(path), "{path}");
            assert_eq!(parse_image_ref(path, "/w"), ParsedImage::Blocked, "{path}");
            assert_eq!(parse_link(path), ParsedLink::Blocked, "{path}");
        }
    }

    #[test]
    fn big_still_pictures_are_kept_small() {
        let picture = |width, height, frames| {
            let frame = image::Frame::new(image::RgbaImage::from_pixel(width, height, image::Rgba([1, 2, 3, 255])));
            shrink(Arc::new(RenderImage::new(vec![frame; frames])))
        };
        let size = |picture: &RenderImage| (picture.size(0).width.0, picture.size(0).height.0);
        assert_eq!(size(&picture(3200, 1000, 1)), (1600, 500));
        assert_eq!(picture(3200, 1000, 1).as_bytes(0).unwrap()[..4], [1, 2, 3, 255]);
        assert_eq!(size(&picture(800, 600, 1)), (800, 600));
        assert_eq!(size(&picture(3200, 1000, 2)), (3200, 1000));
    }

    #[test]
    fn parses_web_mailto_and_blocks_unknown_schemes() {
        assert_eq!(parse_link("https://example.com/a#L1"), ParsedLink::External("https://example.com/a#L1".into()));
        assert_eq!(parse_link("HTTP://example.com"), ParsedLink::External("HTTP://example.com".into()));
        assert_eq!(parse_link("mailto:dev@example.com"), ParsedLink::External("mailto:dev@example.com".into()));
        for bad in [
            "",
            "   ",
            "#section",
            "javascript:alert(1)",
            "javascript:1",
            "data:text/html,hi",
            "baton://open",
            "ftp://example.com/a",
            "tel:12345",
            "vscode://file/tmp/a.rs",
            "foo:bar",
        ] {
            assert_eq!(parse_link(bad), ParsedLink::Blocked, "{bad}");
        }
    }

    #[test]
    fn parses_relative_absolute_and_file_urls_with_lines_spaces_and_windows_paths() {
        let local = |path: &str, line: Option<usize>, column: Option<usize>| {
            ParsedLink::Local(LocalRef {
                path: path.into(),
                place: line.map(|l| Place { line: l, column: column.unwrap_or(1) }),
            })
        };
        assert_eq!(parse_link("src/main.rs"), local("src/main.rs", None, None));
        assert_eq!(parse_link("src/main.rs#L10"), local("src/main.rs", Some(10), Some(1)));
        assert_eq!(parse_link("src/main.rs#L10-L20"), local("src/main.rs", Some(10), Some(1)));
        assert_eq!(parse_link("src/main.rs#l42c7"), local("src/main.rs", Some(42), Some(7)));
        assert_eq!(parse_link("src/main.rs:10"), local("src/main.rs", Some(10), Some(1)));
        assert_eq!(parse_link("src/main.rs:10:5"), local("src/main.rs", Some(10), Some(5)));
        assert_eq!(parse_link("Makefile:12"), local("Makefile", Some(12), Some(1)));
        assert_eq!(parse_link("/abs/my%20file.rs#L3"), local("/abs/my file.rs", Some(3), Some(1)));
        assert_eq!(parse_link("docs/100%25%20done.md"), local("docs/100% done.md", None, None));
        assert_eq!(parse_link("docs/100%.md"), local("docs/100%.md", None, None));
        assert_eq!(parse_link("file:///Users/me/my%20dir/a.rs#L10-L20"), local("/Users/me/my dir/a.rs", Some(10), Some(1)));
        assert_eq!(parse_link("file://localhost/tmp/a.rs:9"), local("/tmp/a.rs", Some(9), Some(1)));
        // Windows paths and file URLs.
        assert_eq!(parse_link(r"C:\repo\src\a.rs:15"), local(r"C:\repo\src\a.rs", Some(15), Some(1)));
        assert_eq!(parse_link("C:/repo/my%20file.rs#L8"), local("C:/repo/my file.rs", Some(8), Some(1)));
        assert_eq!(parse_link("file:///C:/Users/me/a%20b.rs#L12"), local("C:/Users/me/a b.rs", Some(12), Some(1)));
        assert_eq!(parse_link("file:///c%3A/work/lib.rs"), local("c:/work/lib.rs", None, None));
    }

    #[test]
    fn refuses_unc_and_remote_file_hosts_for_both_links_and_images() {
        for unc in [
            r"\\server\share\a.png",
            r"\\10.0.0.1\c$\secret.txt",
            r"\\?\UNC\server\share\a.rs",
            "//server/share/a.png",
            "file://server/share/a.png",
            "file://192.168.1.5/share/a.rs#L1",
            "file://evil.example/share/a.png",
            "file:///tmp/a%00b.png",
        ] {
            assert_eq!(parse_link(unc), ParsedLink::Blocked, "link: {unc}");
            assert_eq!(parse_image_ref(unc, "/work"), ParsedImage::Blocked, "image: {unc}");
        }
    }

    #[test]
    fn parses_remote_and_local_images() {
        assert_eq!(
            parse_image_ref("https://cdn.example.com/pic.png?v=1", "/work"),
            ParsedImage::Remote {
                url: "https://cdn.example.com/pic.png?v=1".into(),
                host: Some("cdn.example.com".into()),
            }
        );
        assert_eq!(
            parse_image_ref("shots/my%20pic.png", "/work/app"),
            ParsedImage::Local(PathBuf::from("/work/app").join("shots/my pic.png"))
        );
        assert_eq!(
            parse_image_ref("/tmp/a.svg", "/work/app"),
            ParsedImage::Local(PathBuf::from("/tmp/a.svg"))
        );
        assert_eq!(
            parse_image_ref("file:///tmp/my%20shot.webp", "/work/app"),
            ParsedImage::Local(PathBuf::from("/tmp/my shot.webp"))
        );
        assert_eq!(
            parse_image_ref("file:///C:/Users/me/pic.jpg", "/work/app"),
            ParsedImage::Local(PathBuf::from("C:/Users/me/pic.jpg"))
        );
        assert_eq!(parse_image_ref("data:image/png;base64,AAAA", "/work"), ParsedImage::Blocked);
        assert_eq!(parse_image_ref("javascript:1", "/work"), ParsedImage::Blocked);
    }

    #[test]
    fn image_labels_and_scaling() {
        assert_eq!(remote_image_label("Diagram", Some("example.com")).as_ref(), "Diagram (example.com)");
        assert_eq!(remote_image_label("   ", Some("example.com")).as_ref(), "Image (example.com)");
        assert_eq!(broken_image_label("Chart", "docs/chart.png").as_ref(), "Chart (chart.png)");
        assert_eq!(broken_image_label("chart.png", "docs/chart.png").as_ref(), "chart.png");
        assert_eq!(broken_image_label("", "file:///tmp/my%20pic.png").as_ref(), "my pic.png");

        assert_eq!(fit_image_size(1000., 500., 764., 420.), (764., 382.));
        assert_eq!(fit_image_size(500., 1000., 764., 420.), (210., 420.));
        assert_eq!(fit_image_size(120., 80., 764., 420.), (120., 80.));
        assert_eq!(fit_image_size(1000., 500., 350., 420.), (350., 175.));
    }

    #[test]
    fn detects_supported_formats_only() {
        assert_eq!(detect_image_format(b"\x89PNG\r\n\x1a\nrest", Path::new("a.bin")), Some(ImageFormat::Png));
        assert_eq!(detect_image_format(b"\xFF\xD8\xFFrest", Path::new("a.jpg")), Some(ImageFormat::Jpeg));
        assert_eq!(detect_image_format(b"GIF89arest", Path::new("a.gif")), Some(ImageFormat::Gif));
        assert_eq!(detect_image_format(b"RIFF1234WEBPrest", Path::new("a.webp")), Some(ImageFormat::Webp));
        assert_eq!(detect_image_format(b"<svg xmlns='http://www.w3.org/2000/svg'/>", Path::new("a.svg")), Some(ImageFormat::Svg));
        assert_eq!(detect_image_format(b"not an svg", Path::new("a.svg")), None);
        assert_eq!(detect_image_format(b"BM\x00\x00", Path::new("a.bmp")), None);
    }

    #[test]
    fn resolves_link_actions_inside_outside_missing_and_symlink_escape() {
        let base = std::env::temp_dir().join(format!("baton-chat-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let work = base.join("work");
        let outside = base.join("outside");
        fs::create_dir_all(work.join("src")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let inside_file = work.join("src/a.rs");
        let outside_file = outside.join("secret.txt");
        fs::write(&inside_file, "fn main() {}\n").unwrap();
        fs::write(&outside_file, "secret\n").unwrap();
        let cwd = work.to_string_lossy().into_owned();

        // Inside via relative, absolute, and file:// with line number.
        assert_eq!(
            resolve_link_action(&cwd, "src/a.rs#L10-L20"),
            LinkAction::OpenEditor { rel: "src/a.rs".into(), place: Some(Place { line: 10, column: 1 }) }
        );
        assert_eq!(
            resolve_link_action(&cwd, &format!("{}:5", inside_file.display())),
            LinkAction::OpenEditor { rel: "src/a.rs".into(), place: Some(Place { line: 5, column: 1 }) }
        );
        let file_url = url::Url::from_file_path(&inside_file).unwrap();
        assert_eq!(
            resolve_link_action(&cwd, &format!("{file_url}#L3")),
            LinkAction::OpenEditor { rel: "src/a.rs".into(), place: Some(Place { line: 3, column: 1 }) }
        );

        // Outside via relative `..` or absolute -> Reveal only, never OpenEditor.
        let canon_outside = strip_verbatim_prefix(&fs::canonicalize(&outside_file).unwrap());
        assert_eq!(resolve_link_action(&cwd, "../outside/secret.txt"), LinkAction::Reveal(canon_outside.clone()));
        assert_eq!(
            resolve_link_action(&cwd, &outside_file.to_string_lossy()),
            LinkAction::Reveal(canon_outside.clone())
        );

        // Escaping symlink inside `work` -> Reveal only, never OpenEditor.
        #[cfg(unix)]
        {
            let link = work.join("escape.txt");
            std::os::unix::fs::symlink(&outside_file, &link).unwrap();
            assert_eq!(resolve_link_action(&cwd, "escape.txt"), LinkAction::Reveal(canon_outside));
        }

        // Missing file -> Missing with filename.
        assert_eq!(resolve_link_action(&cwd, "src/nope.rs"), LinkAction::Missing("nope.rs".into()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn resolves_markdown_definitions_and_lexical_root() {
        let md = "Text ![a][Logo]\n\n[logo]: <docs/my logo.png> \"Title\"\n[other]: https://a.test/x.png\n";
        assert_eq!(resolve_markdown_definition(md, "Logo").as_deref(), Some("docs/my logo.png"));
        assert_eq!(resolve_markdown_definition(md, "other").as_deref(), Some("https://a.test/x.png"));
        assert_eq!(resolve_markdown_definition(md, "missing"), None);

        assert_eq!(
            lexical_inside_root("/work/app", "shots/a.png"),
            Some((PathBuf::from("/work/app").join("shots/a.png"), "shots/a.png".into()))
        );
        assert_eq!(
            lexical_inside_root("/work/app", "file:///work/app/shots/a%20b.png"),
            Some((PathBuf::from("/work/app").join("shots/a b.png"), "shots/a b.png".into()))
        );
        assert_eq!(lexical_inside_root("/work/app", "../outside.png"), None);
        assert_eq!(lexical_inside_root("/work/app", "https://example.com/a.png"), None);
        assert_eq!(lexical_inside_root("/work/app", "file://server/share/a.png"), None);
    }
}
