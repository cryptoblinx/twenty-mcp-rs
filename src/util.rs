//! Input validation and output size limits.

use serde::Serialize;
use uuid::Uuid;

/// Default page size for agents: keep list payloads small; ask for more with `limit` / `cursor`.
pub const DEFAULT_LIMIT: i64 = 10;
pub const MAX_LIMIT: i64 = 60;
pub const MAX_PARAM_CHARS: usize = 1000;
/// Upper bound for the JSON of a single tool response (context diet for LLM tool results).
pub const MAX_OUTPUT_CHARS: usize = 50_000;

/// Keys kept when `find_records` runs with `compact: true` (plus always `id` when present).
const COMPACT_KEYS: &[&str] = &[
    "id",
    "name",
    "label",
    "title",
    "subject",
    "stage",
    "status",
    "domainName",
    "emails",
    "createdAt",
    "updatedAt",
];

/// Cuts `text` to at most `max` characters, appending `…` when something was removed.
pub fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_owned(),
        Some((end, _)) => format!("{}…", &text[..end]),
    }
}

/// `limit` clamped to `1..=MAX_LIMIT`, `DEFAULT_LIMIT` when absent.
pub fn clamp_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// Twenty's REST API only accepts depth 0 (no relations) or 1 (direct relations).
pub fn check_depth(depth: Option<i64>) -> Result<i64, String> {
    match depth.unwrap_or(0) {
        d @ (0 | 1) => Ok(d),
        d => Err(format!("depth must be 0 or 1 (got {d})")),
    }
}

pub fn check_uuid(id: &str) -> Result<String, String> {
    Uuid::parse_str(id.trim())
        .map(|u| u.hyphenated().to_string())
        .map_err(|_| {
            format!(
                "'{}' is not a valid record id (expected a UUID)",
                truncate_chars(id, 80)
            )
        })
}

/// A free-text query parameter (`filter`, `order_by`, `cursor`): `None` when blank, an error
/// when too long or containing control characters.
pub fn check_param(name: &str, value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > MAX_PARAM_CHARS {
        return Err(format!(
            "{name} is longer than {MAX_PARAM_CHARS} characters"
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("{name} must not contain control characters"));
    }
    Ok(Some(value.to_owned()))
}

pub fn json_len<T: Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

/// Keeps `id` and a small set of label-like fields so list pages stay cheap for the model.
pub fn compact_record(record: &serde_json::Value) -> serde_json::Value {
    let Some(obj) = record.as_object() else {
        return record.clone();
    };
    let mut out = serde_json::Map::new();
    for key in COMPACT_KEYS {
        if let Some(v) = obj.get(*key) {
            out.insert((*key).to_owned(), v.clone());
        }
    }
    if out.is_empty() {
        // Unknown shape: keep at most the first few keys rather than dropping everything.
        for (k, v) in obj.iter().take(6) {
            out.insert(k.clone(), v.clone());
        }
    }
    serde_json::Value::Object(out)
}

/// Drops items from the end of `items` until they serialize under [`MAX_OUTPUT_CHARS`], with
/// headroom for the rest of the response. Returns how many items were dropped.
pub fn fit_items<T: Serialize>(items: &mut Vec<T>) -> usize {
    let budget = MAX_OUTPUT_CHARS - 1000;
    let mut dropped = 0;
    loop {
        let len = json_len(&items[..]);
        if items.is_empty() || len <= budget {
            return dropped;
        }
        // Halve while far over budget, then settle item by item.
        let step = if len > budget * 2 {
            items.len().div_ceil(2)
        } else {
            1
        };
        items.truncate(items.len() - step);
        dropped += step;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_limit() {
        assert_eq!(clamp_limit(None), 10);
        assert_eq!(clamp_limit(Some(0)), 1);
        assert_eq!(clamp_limit(Some(-5)), 1);
        assert_eq!(clamp_limit(Some(60)), 60);
        assert_eq!(clamp_limit(Some(1000)), 60);
    }

    #[test]
    fn depth_only_zero_or_one() {
        assert_eq!(check_depth(None), Ok(0));
        assert_eq!(check_depth(Some(1)), Ok(1));
        assert!(check_depth(Some(2)).is_err());
        assert!(check_depth(Some(-1)).is_err());
    }

    #[test]
    fn uuid_validation() {
        let id = "8D6E1F0A-4A57-4C3B-9F0E-2B1C3D4E5F60";
        assert_eq!(check_uuid(id).unwrap(), id.to_lowercase());
        assert!(check_uuid("not-a-uuid").is_err());
        assert!(check_uuid("../companies").is_err());
        assert!(check_uuid("").is_err());
    }

    #[test]
    fn params_are_trimmed_bounded_and_clean() {
        assert_eq!(check_param("filter", None), Ok(None));
        assert_eq!(check_param("filter", Some("  ")), Ok(None));
        assert_eq!(
            check_param("filter", Some(" a[eq]:1 ")),
            Ok(Some("a[eq]:1".into()))
        );
        assert!(check_param("filter", Some(&"x".repeat(1001))).is_err());
        assert!(check_param("filter", Some(&"x".repeat(1000))).is_ok());
        assert!(check_param("filter", Some("a\nb")).is_err());
    }

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate_chars("héllo", 2), "hé…");
        assert_eq!(truncate_chars("hi", 2), "hi");
    }

    #[test]
    fn fits_items_under_budget() {
        let mut items: Vec<String> = (0..500).map(|_| "y".repeat(1000)).collect();
        let dropped = fit_items(&mut items);
        assert!(dropped > 0 && !items.is_empty());
        assert!(json_len(&items) <= MAX_OUTPUT_CHARS);
        assert_eq!(items.len() + dropped, 500);
    }

    #[test]
    fn compact_record_keeps_label_fields() {
        let full = serde_json::json!({
            "id": "8d6e1f0a-4a57-4c3b-9f0e-2b1c3d4e5f60",
            "name": "Acme",
            "annualRevenue": {"amountMicros": "1"},
            "stage": "open",
            "notes": "long prose the model should not list"
        });
        let c = compact_record(&full);
        assert_eq!(c["name"], "Acme");
        assert_eq!(c["stage"], "open");
        assert!(c.get("notes").is_none());
        assert!(c.get("annualRevenue").is_none());
    }
}
