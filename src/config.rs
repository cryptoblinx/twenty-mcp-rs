//! Configuration from environment variables.

use std::{fmt, time::Duration};

use url::Url;

pub const ENV_URL: &str = "TWENTY_API_URL";
pub const ENV_KEY: &str = "TWENTY_API_KEY";
pub const ENV_TIMEOUT: &str = "TWENTY_TIMEOUT_SECS";
pub const DEFAULT_TIMEOUT_SECS: u64 = 15;

/// Connection settings for one Twenty workspace.
#[derive(Clone)]
pub struct Config {
    pub api_url: Url,
    pub api_key: String,
    pub timeout: Duration,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("api_url", &self.api_url.as_str())
            .field("api_key", &"***")
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Config {
    pub fn new(api_url: &str, api_key: &str, timeout: Duration) -> Result<Self, String> {
        let api_url = Url::parse(api_url.trim())
            .map_err(|e| format!("{ENV_URL} is not a valid URL ({e})"))?;
        if !matches!(api_url.scheme(), "http" | "https") || api_url.host_str().is_none() {
            return Err(format!("{ENV_URL} must be an http(s) URL with a host"));
        }
        if !api_url.username().is_empty() || api_url.password().is_some() {
            return Err(format!("{ENV_URL} must not contain credentials"));
        }
        if api_url.query().is_some() || api_url.fragment().is_some() {
            return Err(format!("{ENV_URL} must not contain a query or fragment"));
        }
        let api_key = api_key.trim().to_owned();
        if api_key.chars().any(|c| c.is_control() || c == ' ') {
            return Err(format!(
                "{ENV_KEY} contains whitespace or control characters"
            ));
        }
        Ok(Self {
            api_url,
            api_key,
            timeout,
        })
    }

    /// Reads the configuration from the process environment.
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the configuration through `lookup`; errors name the variables, never their values.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let get = |name: &str| lookup(name).filter(|v| !v.trim().is_empty());
        let (url, key) = (get(ENV_URL), get(ENV_KEY));
        let missing: Vec<&str> = [(ENV_URL, url.is_none()), (ENV_KEY, key.is_none())]
            .into_iter()
            .filter_map(|(name, absent)| absent.then_some(name))
            .collect();
        let (Some(url), Some(key)) = (url, key) else {
            return Err(format!(
                "missing required environment variable(s): {}",
                missing.join(", ")
            ));
        };
        let timeout = match get(ENV_TIMEOUT) {
            None => DEFAULT_TIMEOUT_SECS,
            Some(raw) => match raw.trim().parse::<u64>() {
                Ok(secs @ 1..=600) => secs,
                _ => {
                    return Err(format!(
                        "{ENV_TIMEOUT} must be a whole number between 1 and 600"
                    ));
                }
            },
        };
        Self::new(&url, &key, Duration::from_secs(timeout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn missing_vars_are_named_without_values() {
        let err = Config::from_lookup(lookup(&[])).unwrap_err();
        assert!(err.contains(ENV_URL) && err.contains(ENV_KEY), "{err}");
        let err =
            Config::from_lookup(lookup(&[(ENV_URL, "http://x"), (ENV_KEY, "  ")])).unwrap_err();
        assert!(err.contains(ENV_KEY) && !err.contains(ENV_URL), "{err}");
    }

    #[test]
    fn parses_defaults_and_timeout() {
        let c = Config::from_lookup(lookup(&[
            (ENV_URL, "http://localhost:3000"),
            (ENV_KEY, "k"),
        ]))
        .unwrap();
        assert_eq!(c.timeout, Duration::from_secs(DEFAULT_TIMEOUT_SECS));
        let c = Config::from_lookup(lookup(&[
            (ENV_URL, "http://localhost:3000"),
            (ENV_KEY, "k"),
            (ENV_TIMEOUT, "5"),
        ]))
        .unwrap();
        assert_eq!(c.timeout, Duration::from_secs(5));
        let bad = lookup(&[(ENV_URL, "http://x"), (ENV_KEY, "k"), (ENV_TIMEOUT, "0")]);
        assert!(Config::from_lookup(bad).is_err());
    }

    #[test]
    fn rejects_bad_urls_and_debug_hides_key() {
        for url in ["ftp://x", "not a url", "http://u:p@x", "http://x/?a=1"] {
            assert!(
                Config::new(url, "k", Duration::from_secs(1)).is_err(),
                "{url}"
            );
        }
        let c = Config::new("http://x", "supersecret", Duration::from_secs(1)).unwrap();
        assert!(!format!("{c:?}").contains("supersecret"));
    }
}
