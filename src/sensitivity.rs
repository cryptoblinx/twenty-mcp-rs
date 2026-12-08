//! Agent Raft sensitivity ceiling — omit high-risk CRM fields toward the LLM.

use serde_json::{Map, Value};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Public = 0,
    Internal = 1,
    Restricted = 2,
}

impl Level {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "public" => Ok(Self::Public),
            "internal" => Ok(Self::Internal),
            "restricted" => Ok(Self::Restricted),
            _ => Err("RAFT_SENSITIVITY_CEILING must be public|internal|restricted".into()),
        }
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var("RAFT_SENSITIVITY_CEILING") {
            Ok(v) if !v.trim().is_empty() => Self::parse(&v),
            _ => Ok(Self::Internal),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Restricted => "restricted",
        }
    }

    /// Under `public`, strip email/phone-like keys from LLM-facing JSON.
    pub fn omit_contact_fields(self) -> bool {
        matches!(self, Self::Public)
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn is_sensitive_key(key: &str) -> bool {
    matches!(
        key,
        "emails"
            | "email"
            | "primaryEmail"
            | "additionalEmails"
            | "phones"
            | "phone"
            | "primaryPhoneNumber"
            | "primaryPhoneCallingCode"
            | "primaryPhoneCountryCode"
            | "additionalPhones"
            | "mobile"
            | "mobilePhone"
            | "phoneNumber"
    ) || key.to_ascii_lowercase().contains("email")
        || key.to_ascii_lowercase().ends_with("phone")
        || key.to_ascii_lowercase().contains("phonenumber")
}

/// Drop sensitive keys recursively. Returns how many keys were removed.
pub fn omit_sensitive_fields(value: &mut Value) -> usize {
    match value {
        Value::Object(map) => omit_from_map(map),
        Value::Array(items) => items.iter_mut().map(omit_sensitive_fields).sum(),
        _ => 0,
    }
}

fn omit_from_map(map: &mut Map<String, Value>) -> usize {
    let mut removed = 0;
    let keys: Vec<String> = map.keys().cloned().collect();
    for key in keys {
        if is_sensitive_key(&key) {
            map.remove(&key);
            removed += 1;
        } else if let Some(child) = map.get_mut(&key) {
            removed += omit_sensitive_fields(child);
        }
    }
    removed
}

/// Apply host ceiling to a record list / single record. Appends a note when anything was withheld.
pub fn apply_ceiling_to_value(
    value: &mut Value,
    ceiling: Level,
    note: &mut Option<String>,
) -> usize {
    if !ceiling.omit_contact_fields() {
        return 0;
    }
    let n = omit_sensitive_fields(value);
    if n > 0 {
        let msg = format!(
            "withheld {n} contact field(s) (RAFT_SENSITIVITY_CEILING={ceiling})"
        );
        *note = Some(match note.take() {
            Some(prev) => format!("{prev} {msg}"),
            None => msg,
        });
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn public_strips_emails() {
        let mut v = json!({
            "id": "8d6e1f0a-4a57-4c3b-9f0e-2b1c3d4e5f60",
            "name": {"firstName": "Ann"},
            "emails": {"primaryEmail": "a@b.com"},
            "stage": "NEW"
        });
        let n = omit_sensitive_fields(&mut v);
        assert!(n >= 1);
        assert!(v.get("emails").is_none());
        assert_eq!(v["stage"], "NEW");
    }

    #[test]
    fn internal_keeps_emails_via_apply() {
        let mut v = json!({"emails": {"primaryEmail": "a@b.com"}});
        let mut note = None;
        let n = apply_ceiling_to_value(&mut v, Level::Internal, &mut note);
        assert_eq!(n, 0);
        assert!(v.get("emails").is_some());
        assert!(note.is_none());
    }
}
