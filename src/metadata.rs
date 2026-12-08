//! Workspace object metadata (`GET /rest/metadata/objects`), cached in memory.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::client::{TwentyClient, TwentyError};

pub const CACHE_TTL: Duration = Duration::from_secs(60);
const PAGE_SIZE: &str = "60";
const MAX_PAGES: usize = 100;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectMeta {
    pub name_singular: String,
    pub name_plural: String,
    #[serde(default)]
    pub label_singular: Option<String>,
    #[serde(default)]
    pub label_plural: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_custom: Option<bool>,
    #[serde(default)]
    pub is_system: Option<bool>,
    #[serde(default)]
    pub is_active: Option<bool>,
    #[serde(default)]
    pub fields: Vec<FieldMeta>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldMeta {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(rename = "type", default)]
    pub field_type: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_nullable: Option<bool>,
    #[serde(default)]
    pub is_custom: Option<bool>,
    #[serde(default)]
    pub is_system: Option<bool>,
    #[serde(default)]
    pub is_active: Option<bool>,
    #[serde(default)]
    pub options: Option<Value>,
}

impl ObjectMeta {
    pub fn active(&self) -> bool {
        self.is_active.unwrap_or(true)
    }

    pub fn system(&self) -> bool {
        self.is_system.unwrap_or(false)
    }

    fn matches(&self, name: &str) -> bool {
        self.name_singular.eq_ignore_ascii_case(name) || self.name_plural.eq_ignore_ascii_case(name)
    }
}

pub type Objects = Arc<Vec<ObjectMeta>>;

#[derive(Default)]
pub struct MetadataCache {
    slot: Mutex<Option<(Instant, Objects)>>,
}

impl MetadataCache {
    /// Active objects of the workspace, from cache when younger than [`CACHE_TTL`].
    pub async fn objects(&self, client: &TwentyClient) -> Result<Objects, TwentyError> {
        self.load(client, false).await
    }

    /// Finds an active object by `nameSingular` or `namePlural` (case-insensitive). A miss on
    /// cached data refreshes once, so objects created a moment ago are found.
    pub async fn resolve(&self, client: &TwentyClient, name: &str) -> Result<ObjectMeta, String> {
        let name = name.trim();
        let mut objects = self.load(client, false).await.map_err(|e| e.message)?;
        if !objects.iter().any(|o| o.matches(name)) {
            objects = self.load(client, true).await.map_err(|e| e.message)?;
        }
        objects
            .iter()
            .find(|o| o.matches(name))
            .cloned()
            .ok_or_else(|| {
                let mut names: Vec<&str> =
                    objects.iter().map(|o| o.name_singular.as_str()).collect();
                names.sort_unstable();
                format!(
                    "Unknown object '{}'. Valid objects (nameSingular; namePlural also works): {}",
                    crate::util::truncate_chars(name, 80),
                    names.join(", ")
                )
            })
    }

    async fn load(&self, client: &TwentyClient, force: bool) -> Result<Objects, TwentyError> {
        let mut slot = self.slot.lock().await;
        if let Some((at, objects)) = slot.as_ref()
            && !force
            && at.elapsed() < CACHE_TTL
        {
            return Ok(objects.clone());
        }
        let objects = Arc::new(fetch_objects(client).await?);
        *slot = Some((Instant::now(), objects.clone()));
        Ok(objects)
    }
}

async fn fetch_objects(client: &TwentyClient) -> Result<Vec<ObjectMeta>, TwentyError> {
    let unexpected = |what: &str| TwentyError {
        status: None,
        message: format!("Twenty returned the object metadata in an unexpected shape ({what})"),
    };
    let mut objects = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut query = vec![("limit", PAGE_SIZE)];
        if let Some(c) = cursor.as_deref() {
            query.push(("starting_after", c));
        }
        let page = client.get(&["rest", "metadata", "objects"], &query).await?;
        // `data` is the list itself, or `{ "objects": [...] }` on older workspaces.
        let list = match page.get("data") {
            Some(Value::Array(list)) => list,
            Some(Value::Object(map)) => match map.get("objects") {
                Some(Value::Array(list)) => list,
                _ => return Err(unexpected("no objects list")),
            },
            _ => return Err(unexpected("no data")),
        };
        for item in list {
            let object: ObjectMeta = serde_json::from_value(item.clone())
                .map_err(|_| unexpected("object without names"))?;
            if object.active() {
                objects.push(object);
            }
        }
        let info = page.get("pageInfo");
        let has_next = info
            .and_then(|i| i.get("hasNextPage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !has_next {
            return Ok(objects);
        }
        let next = info
            .and_then(|i| i.get("endCursor"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if next.is_none() || next == cursor {
            break;
        }
        cursor = next;
    }
    Err(unexpected("pagination does not end"))
}
