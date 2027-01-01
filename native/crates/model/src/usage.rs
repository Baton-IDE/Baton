//! Account-level quota extraction and active-limit detection.
//! Mirrors `src/usage.ts` and `accountLimit` in `src/handoff.ts`.

use crate::types::{AccountUsage, QuotaEntry, QuotaStatus};
use serde_json::Value;
use std::collections::BTreeMap;

/// Active limit returned by [`account_limit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountLimit {
    pub resets_at: Option<u64>,
}

fn claude_limit_label(kind: &str) -> &'static str {
    match kind {
        "five_hour" => t!("5-hour limit"),
        "seven_day" => t!("Weekly limit"),
        "seven_day_opus" => t!("Weekly Opus limit"),
        "seven_day_sonnet" => t!("Weekly Sonnet limit"),
        "seven_day_overage_included" => t!("Weekly limit (incl. extra usage)"),
        "overage" => t!("Extra usage"),
        _ => t!("Subscription limit"),
    }
}

fn claude_status(status: &str) -> QuotaStatus {
    match status {
        "allowed" => QuotaStatus::Ok,
        "allowed_warning" => QuotaStatus::Warning,
        "rejected" => QuotaStatus::Limited,
        _ => QuotaStatus::Ok,
    }
}

fn claude_entry(kind: &str, w: &serde_json::Map<String, Value>, detail: Option<&str>) -> QuotaEntry {
    let status = w
        .get("status")
        .and_then(Value::as_str)
        .map_or(QuotaStatus::Ok, claude_status);
    let utilization = w
        .get("utilization")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|u| if u <= 1.0 { u * 100.0 } else { u });
    let resets_at = w
        .get("resetsAt")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|r| (if r < 1e12 { r * 1000.0 } else { r }).round() as u64);

    QuotaEntry {
        id: format!("claude:{kind}"),
        label: claude_limit_label(kind).to_owned(),
        status,
        utilization,
        resets_at,
        detail: detail.map(ToOwned::to_owned),
        group: None,
    }
}

fn has_non_empty_status(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

fn from_claude(update: &Value) -> Vec<QuotaEntry> {
    let Some(info) = update
        .get("_meta")
        .and_then(|m| m.get("_claude/rateLimit"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let overage = info
        .get("isUsingOverage")
        .and_then(Value::as_bool)
        .filter(|b| *b)
        .map(|_| t!("Using extra usage"));
    let rate_limit_type = info.get("rateLimitType").and_then(Value::as_str);

    if let Some(windows) = info.get("unifiedWindows").and_then(Value::as_object) {
        return windows
            .iter()
            .filter_map(|(kind, raw)| {
                let w = raw.as_object()?;
                if !has_non_empty_status(w) {
                    return None;
                }
                let detail = if rate_limit_type == Some(kind.as_str()) {
                    overage
                } else {
                    None
                };
                Some(claude_entry(kind, w, detail))
            })
            .collect();
    }

    if has_non_empty_status(info) {
        vec![claude_entry(rate_limit_type.unwrap_or("plan"), info, overage)]
    } else {
        Vec::new()
    }
}

/// Extract account-level quota entries from an ACP update payload (e.g. Claude rate limits).
pub fn quotas_from_update(update: &Value) -> Vec<QuotaEntry> {
    from_claude(update)
}

fn group_label(name: Option<&str>) -> String {
    match name {
        Some("Gemini Models") => "Gemini".to_owned(),
        Some("Claude and GPT models") => "Claude·GPT".to_owned(),
        Some("codex") => "Codex".to_owned(),
        Some(other) => other.to_owned(),
        None => t!("Model").to_owned(),
    }
}

fn window_label(window: Option<&str>, fallback: Option<&str>) -> String {
    if window == Some("weekly") {
        return tc!("after a group name", "weekly limit").to_owned();
    }
    if let Some(w) = window
        && w.len() >= 2
    {
        let (digits, unit) = w.split_at(w.len() - 1);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            match unit {
                "m" => return t!("{digits}-minute limit", digits),
                "h" => return t!("{digits}-hour limit", digits),
                "d" => return t!("{digits}-day limit", digits),
                _ => {}
            }
        }
    }
    fallback.unwrap_or(tc!("after a group name", "limit")).to_owned()
}

/// Normalize an `account-usage` report payload into [`QuotaEntry`] values.
/// Handles both Codex (`resets_at` unix seconds) and Antigravity (`reset_time` ISO-8601).
pub fn quotas_from_usage_report(usage: &Value) -> Vec<QuotaEntry> {
    let Some(groups) = usage.get("groups").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for g in groups {
        let Some(g_obj) = g.as_object() else {
            continue;
        };
        let Some(buckets) = g_obj.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        let g_name = g_obj.get("name").and_then(Value::as_str);
        let raw_group = g_name.unwrap_or_default().to_owned();
        let group = group_label(g_name);
        let detail = g_obj
            .get("description")
            .and_then(Value::as_str)
            .map(|d| {
                d.strip_prefix("Models within this group: ")
                    .unwrap_or(d)
                    .to_owned()
            });

        for b in buckets {
            let Some(b_obj) = b.as_object() else {
                continue;
            };
            let left = b_obj
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
                .map(|n| n.clamp(0.0, 1.0));
            let resets_at = b_obj
                .get("resets_at")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && *n >= 0.0)
                .map(|sec| (sec * 1000.0).round() as u64)
                .or_else(|| {
                    b_obj
                        .get("reset_time")
                        .and_then(Value::as_str)
                        .and_then(parse_iso8601_ms)
                });
            let b_window = b_obj.get("window").and_then(Value::as_str);
            let b_name = b_obj.get("name").and_then(Value::as_str);
            let id_suffix = match b_obj.get("id") {
                Some(Value::String(s)) => s.clone(),
                Some(other) if !other.is_null() => other.to_string(),
                _ => {
                    let gn = g_name.unwrap_or("undefined");
                    let bw = b_window.unwrap_or("undefined");
                    format!("{gn}-{bw}")
                }
            };
            let status = match left {
                None => QuotaStatus::Ok,
                Some(f) if f <= 0.0 => QuotaStatus::Limited,
                Some(f) if f < 0.1 => QuotaStatus::Warning,
                Some(_) => QuotaStatus::Ok,
            };
            out.push(QuotaEntry {
                id: format!("antigravity:{id_suffix}"),
                label: format!("{group} {}", window_label(b_window, b_name)),
                status,
                utilization: left.map(|f| (1.0 - f) * 100.0),
                resets_at,
                detail: detail.clone(),
                group: Some(raw_group.clone()),
            });
        }
    }
    out
}

fn max_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    }
}

fn model_family(model: Option<&str>) -> Option<&'static str> {
    let m = model?.to_lowercase();
    if m.starts_with("gemini") {
        Some("gemini")
    } else if m.contains("claude") || m.contains("gpt") {
        Some("claude") // "Claude and GPT models"
    } else {
        None
    }
}

/// Whether an account's usage report shows an active limit (future or unknown reset).
/// For grouped reports (e.g. Antigravity), `model` selects matching model-family groups;
/// without a matching family, every group must be spent.
pub fn account_limit(
    usage: Option<&AccountUsage>,
    model: Option<&str>,
    now_ms: u64,
) -> Option<AccountLimit> {
    let usage = usage?;
    let is_spent =
        |entry: &QuotaEntry| entry.status == QuotaStatus::Limited && entry.resets_at.is_none_or(|r| r > now_ms);

    let mut ungrouped_hit = false;
    let mut ungrouped_max: Option<u64> = None;
    let mut groups: BTreeMap<&str, Option<Option<u64>>> = BTreeMap::new();

    for entry in usage.entries.values() {
        if let Some(group) = entry.group.as_deref() {
            let slot = groups.entry(group).or_insert(None);
            if is_spent(entry) {
                *slot = Some(match *slot {
                    None => entry.resets_at,
                    Some(prev) => max_opt(prev, entry.resets_at),
                });
            }
        } else if is_spent(entry) {
            ungrouped_hit = true;
            ungrouped_max = max_opt(ungrouped_max, entry.resets_at);
        }
    }

    let ungrouped_limit = ungrouped_hit.then_some(AccountLimit {
        resets_at: ungrouped_max,
    });

    let grouped_limit = if groups.is_empty() {
        None
    } else {
        let family = model_family(model);
        let own: Vec<Option<Option<u64>>> = family
            .map(|f| {
                groups
                    .iter()
                    .filter(|(name, _)| name.to_lowercase().contains(f))
                    .map(|(_, spent)| *spent)
                    .collect()
            })
            .unwrap_or_default();
        if !own.is_empty() {
            let mut hit = false;
            let mut max_reset = None;
            for reset in own.into_iter().flatten() {
                hit = true;
                max_reset = max_opt(max_reset, reset);
            }
            hit.then_some(AccountLimit {
                resets_at: max_reset,
            })
        } else if groups.values().all(Option::is_some) {
            let min_reset = groups.values().copied().flatten().flatten().min();
            Some(AccountLimit {
                resets_at: min_reset,
            })
        } else {
            None
        }
    };

    match (ungrouped_limit, grouped_limit) {
        (None, other) | (other, None) => other,
        (Some(a), Some(b)) => Some(AccountLimit {
            resets_at: max_opt(a.resets_at, b.resets_at),
        }),
    }
}

/// Parse an ASCII ISO-8601 / RFC 3339 timestamp into Unix epoch milliseconds.
/// Returns `None` on malformed input or timestamps before the Unix epoch.
pub(crate) fn parse_iso8601_ms(s: &str) -> Option<u64> {
    let b = s.trim().as_bytes();
    if b.len() < 16 {
        return None;
    }
    let year = parse_digits(b, 0, 4)? as i64;
    if b.get(4) != Some(&b'-') {
        return None;
    }
    let month = parse_digits(b, 5, 2)?;
    if b.get(7) != Some(&b'-') {
        return None;
    }
    let day = parse_digits(b, 8, 2)?;
    if !matches!(b.get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    let hour = parse_digits(b, 11, 2)?;
    if b.get(13) != Some(&b':') {
        return None;
    }
    let minute = parse_digits(b, 14, 2)?;
    if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 {
        return None;
    }

    let mut pos = 16;
    let mut second = 0u32;
    let mut millis = 0i64;
    if b.get(pos) == Some(&b':') {
        second = parse_digits(b, pos + 1, 2)?;
        if second > 59 {
            return None;
        }
        pos += 3;
        if b.get(pos) == Some(&b'.') {
            pos += 1;
            let frac_start = pos;
            let mut weight = 100i64;
            while pos < b.len() && b[pos].is_ascii_digit() {
                if weight > 0 {
                    millis += (b[pos] - b'0') as i64 * weight;
                    weight /= 10;
                }
                pos += 1;
            }
            if pos == frac_start {
                return None;
            }
        }
    }

    let tz_offset_secs: i64 = match b.get(pos) {
        None => 0,
        Some(b'Z' | b'z') => {
            pos += 1;
            0
        }
        Some(sign @ (b'+' | b'-')) => {
            let dir = if *sign == b'+' { 1i64 } else { -1i64 };
            pos += 1;
            let off_h = parse_digits(b, pos, 2)? as i64;
            pos += 2;
            let off_m = if b.get(pos) == Some(&b':') {
                pos += 1;
                let m = parse_digits(b, pos, 2)? as i64;
                pos += 2;
                m
            } else if pos + 2 <= b.len() && b[pos].is_ascii_digit() {
                let m = parse_digits(b, pos, 2)? as i64;
                pos += 2;
                m
            } else {
                0
            };
            if off_h > 23 || off_m > 59 {
                return None;
            }
            dir * (off_h * 3600 + off_m * 60)
        }
        _ => return None,
    };
    if pos != b.len() {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour as i64 * 3600 + minute as i64 * 60 + second as i64)?
        .checked_sub(tz_offset_secs)?;
    let ms = secs.checked_mul(1000)?.checked_add(millis)?;
    u64::try_from(ms).ok()
}

fn parse_digits(bytes: &[u8], start: usize, len: usize) -> Option<u32> {
    let slice = bytes.get(start..start + len)?;
    let mut val = 0u32;
    for &c in slice {
        if !c.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (c - b'0') as u32;
    }
    Some(val)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-date-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_claude_rate_limits() {
        let update = json!({
            "sessionUpdate": "usage_update",
            "used": 1000,
            "size": 200000,
            "_meta": {
                "_claude/rateLimit": {
                    "rateLimitType": "five_hour",
                    "isUsingOverage": true,
                    "unifiedWindows": {
                        "five_hour": { "status": "allowed", "utilization": 0.25, "resetsAt": 1 },
                        "seven_day": { "status": "rejected", "utilization": 100, "resetsAt": 1_700_000_000_000u64 },
                        "ignored": {}
                    }
                }
            }
        });
        let entries = quotas_from_update(&update);
        assert_eq!(entries.len(), 2);
        let five = entries.iter().find(|e| e.id == "claude:five_hour").unwrap();
        assert_eq!(five.label, "5-hour limit");
        assert_eq!(five.status, QuotaStatus::Ok);
        assert_eq!(five.utilization, Some(25.0));
        assert_eq!(five.resets_at, Some(1000));
        assert_eq!(five.detail.as_deref(), Some("Using extra usage"));
        assert_eq!(five.group, None);

        let seven = entries.iter().find(|e| e.id == "claude:seven_day").unwrap();
        assert_eq!(seven.status, QuotaStatus::Limited);
        assert_eq!(seven.utilization, Some(100.0));
        assert_eq!(seven.resets_at, Some(1_700_000_000_000));
        assert_eq!(seven.detail, None);
    }

    #[test]
    fn extracts_codex_and_antigravity_usage_reports() {
        let report = json!({
            "groups": [
                {
                    "name": "codex",
                    "description": "Models within this group: GPT-5",
                    "buckets": [
                        { "id": "b1", "window": "5h", "remaining_fraction": 0.05, "resets_at": 1_700_000_000 }
                    ]
                },
                {
                    "name": "Gemini Models",
                    "buckets": [
                        { "window": "weekly", "remaining_fraction": 0.0, "reset_time": "2026-12-23T12:30:45.250Z" }
                    ]
                }
            ]
        });
        let entries = quotas_from_usage_report(&report);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "antigravity:b1");
        assert_eq!(entries[0].label, "Codex 5-hour limit");
        assert_eq!(entries[0].status, QuotaStatus::Warning);
        assert!((entries[0].utilization.unwrap() - 95.0).abs() < 1e-9);
        assert_eq!(entries[0].resets_at, Some(1_700_000_000_000));
        assert_eq!(entries[0].detail.as_deref(), Some("GPT-5"));
        assert_eq!(entries[0].group.as_deref(), Some("codex"));

        assert_eq!(entries[1].id, "antigravity:Gemini Models-weekly");
        assert_eq!(entries[1].label, "Gemini weekly limit");
        assert_eq!(entries[1].status, QuotaStatus::Limited);
        assert_eq!(entries[1].utilization, Some(100.0));
        assert_eq!(
            entries[1].resets_at,
            parse_iso8601_ms("2026-12-23T12:30:45.250Z")
        );
        assert_eq!(entries[1].group.as_deref(), Some("Gemini Models"));
    }

    #[test]
    fn parses_iso8601_timestamps() {
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_ms("1970-01-01T09:00:01.5+09:00"),
            Some(1500)
        );
        assert_eq!(
            parse_iso8601_ms("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(parse_iso8601_ms("2023-02-29T00:00:00Z"), None);
        assert_eq!(parse_iso8601_ms("not-a-date"), None);
        assert_eq!(parse_iso8601_ms("1969-12-31T23:59:59Z"), None);
    }

    #[test]
    fn detects_active_account_limit() {
        let mut entries = std::collections::BTreeMap::new();
        entries.insert(
            "a".to_owned(),
            QuotaEntry {
                id: "a".to_owned(),
                label: "5h".to_owned(),
                status: QuotaStatus::Limited,
                utilization: Some(100.0),
                resets_at: Some(2_000),
                detail: None,
                group: None,
            },
        );
        entries.insert(
            "b".to_owned(),
            QuotaEntry {
                id: "b".to_owned(),
                label: "7d".to_owned(),
                status: QuotaStatus::Limited,
                utilization: Some(100.0),
                resets_at: Some(5_000),
                detail: None,
                group: None,
            },
        );
        let usage = AccountUsage {
            entries,
            updated_at: 1_000,
        };
        assert_eq!(
            account_limit(Some(&usage), None, 3_000),
            Some(AccountLimit {
                resets_at: Some(5_000)
            })
        );
        assert_eq!(account_limit(Some(&usage), None, 5_000), None);
    }

    #[test]
    fn account_limit_picks_group_by_model() {
        let usage_from = |report: Value| AccountUsage {
            entries: quotas_from_usage_report(&report)
                .into_iter()
                .map(|e| (e.id.clone(), e))
                .collect(),
            updated_at: 0,
        };
        let now_sec = 1_000_000u64;
        let now = now_sec * 1000;
        let reset_iso = "1970-01-12T14:00:00Z";
        let reset = parse_iso8601_ms(reset_iso).unwrap();
        assert!(reset > now);

        let antigravity = usage_from(json!({ "groups": [
            { "name": "Gemini Models", "buckets": [
                { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.4, "resets_at": now_sec + 60 },
            ]},
            { "name": "Claude and GPT models", "buckets": [
                { "id": "3p-5h", "window": "5h", "remaining_fraction": 0.0, "reset_time": reset_iso },
                { "id": "3p-weekly", "window": "weekly", "remaining_fraction": 0.5 },
            ]},
        ]}));
        assert_eq!(account_limit(Some(&antigravity), Some("gemini-3-pro"), now), None);
        assert_eq!(
            account_limit(Some(&antigravity), Some("claude-opus-5-5"), now),
            Some(AccountLimit { resets_at: Some(reset) })
        );
        assert_eq!(
            account_limit(Some(&antigravity), Some("gpt-oss-120b"), now),
            Some(AccountLimit { resets_at: Some(reset) })
        );
        assert_eq!(account_limit(Some(&antigravity), None, now), None);
        assert_eq!(account_limit(Some(&antigravity), Some("whatever"), now), None);

        let both_spent = usage_from(json!({ "groups": [
            { "name": "Gemini Models", "buckets": [
                { "id": "g", "remaining_fraction": 0.0, "resets_at": now_sec + 500 },
            ]},
            { "name": "Claude and GPT models", "buckets": [
                { "id": "c", "remaining_fraction": 0.0, "resets_at": now_sec + 100 },
            ]},
        ]}));
        assert_eq!(
            account_limit(Some(&both_spent), None, now),
            Some(AccountLimit { resets_at: Some((now_sec + 100) * 1000) })
        );

        let codex = usage_from(json!({ "groups": [
            { "name": "codex", "buckets": [
                { "id": "codex-primary", "window": "5h", "remaining_fraction": 0.0 },
                { "id": "codex-secondary", "window": "weekly", "remaining_fraction": 0.3, "resets_at": now_sec + 5 },
            ]},
        ]}));
        assert_eq!(
            account_limit(Some(&codex), Some("gpt-5.5-codex"), now),
            Some(AccountLimit { resets_at: None })
        );
    }
}
