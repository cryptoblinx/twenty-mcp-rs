//! The MCP server: read-only tools over one Twenty workspace.

use std::sync::Arc;

use rmcp::{
    Json, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    client::TwentyClient,
    config::Config,
    metadata::{FieldMeta, MetadataCache, ObjectMeta},
    sensitivity::{self, Level as SensitivityLevel},
    util::{
        MAX_OUTPUT_CHARS, check_depth, check_param, check_uuid, clamp_limit, compact_record,
        fit_items, json_len, truncate_chars,
    },
};

pub const INSTRUCTIONS: &str = "Read-only access to one Twenty CRM workspace. This server can only \
read: it has no way to create, update or delete anything. Workflow: call list_objects to see which \
objects exist, describe_object to learn an object's fields (and the filter syntax), then \
find_records / count_records to query and get_record to fetch one record by id. Objects can be \
named by nameSingular or namePlural. Results are paginated: pass next_cursor back as cursor.";

const FILTER_HELP: &str = "Twenty REST filter syntax (pass as `filter`): \
`field[op]:value`, ops eq, neq, gt, gte, lt, lte, in, like, ilike, startsWith, is. Strings in double \
quotes; `%` is the wildcard for like/ilike. Examples: `name[ilike]:\"%acme%\"`, \
`and(deletedAt[is]:NULL,createdAt[gte]:\"2025-01-01\")`, `or(a[eq]:1,b[eq]:2)`, `not(name[ilike]:\"%test%\")`, \
`id[in]:[\"<uuid>\",\"<uuid>\"]`, `deletedAt[is]:NULL` (or NOT_NULL). Composite fields use dot paths: \
`emails.primaryEmail[eq]:\"x@y.com\"`, `name.firstName[ilike]:\"%ann%\"`, \
`annualRevenue.amountMicros[gte]:1000000000`, `domainName.primaryLinkUrl[ilike]:\"%.com%\"`. \
order_by syntax: `field[Direction]`, comma-separated, directions AscNullsFirst, AscNullsLast, \
DescNullsFirst, DescNullsLast, e.g. `createdAt[DescNullsLast]` or `name[AscNullsFirst],createdAt[DescNullsLast]`.";

// ---------- inputs ----------

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListObjectsArgs {
    /// Also include Twenty's internal system objects (attachments, timeline activities, workspace
    /// members...). Default false.
    #[serde(default)]
    pub include_system: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ObjectArgs {
    /// Object name: nameSingular or namePlural from list_objects (case-insensitive), e.g. `company` or `companies`.
    pub object: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FindRecordsArgs {
    /// Object name: nameSingular or namePlural (case-insensitive).
    pub object: String,
    /// Twenty REST filter, e.g. `name[ilike]:"%acme%"` (see describe_object for the syntax). Max 1000 chars.
    #[serde(default)]
    pub filter: Option<String>,
    /// Sort order, e.g. `createdAt[DescNullsLast]`. Max 1000 chars.
    #[serde(default)]
    pub order_by: Option<String>,
    /// Page size, 1 to 60. Default 10 (small for agent context).
    #[serde(default)]
    pub limit: Option<i64>,
    /// `next_cursor` from a previous call with the same filter/order_by, to get the next page.
    #[serde(default)]
    pub cursor: Option<String>,
    /// 0 = only the record's own fields (default); 1 = also embed directly related records.
    #[serde(default)]
    pub depth: Option<i64>,
    /// When true, each record keeps only id and common label fields (name, stage, …). Use get_record for the full body.
    #[serde(default)]
    pub compact: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetRecordArgs {
    /// Object name: nameSingular or namePlural (case-insensitive).
    pub object: String,
    /// Record id (UUID).
    pub id: String,
    /// 0 = only the record's own fields (default); 1 = also embed directly related records.
    #[serde(default)]
    pub depth: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CountRecordsArgs {
    /// Object name: nameSingular or namePlural (case-insensitive).
    pub object: String,
    /// Optional Twenty REST filter, same syntax as find_records. Max 1000 chars.
    #[serde(default)]
    pub filter: Option<String>,
}

// ---------- outputs ----------

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectSummary {
    pub name_singular: String,
    pub name_plural: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_singular: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_plural: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Absent when the Twenty version does not report it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_custom: Option<bool>,
    pub is_system: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ObjectList {
    pub objects: Vec<ObjectSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SelectOption {
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FieldSummary {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub field_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_nullable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_custom: Option<bool>,
    pub is_system: bool,
    /// Allowed values, for SELECT and MULTI_SELECT fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<SelectOption>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ObjectDescription {
    pub object: ObjectSummary,
    pub fields: Vec<FieldSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FindRecordsOutput {
    pub records: Vec<Value>,
    /// Records matching the filter across all pages.
    pub total_count: Option<u64>,
    /// Pass as `cursor` to get the next page; null on the last page.
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RecordOutput {
    pub record: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CountOutput {
    pub count: u64,
}

// ---------- server ----------

struct Inner {
    client: TwentyClient,
    cache: MetadataCache,
}

#[derive(Clone)]
pub struct TwentyServer {
    inner: Arc<Inner>,
    tool_router: ToolRouter<Self>,
}

impl TwentyServer {
    pub fn new(config: &Config) -> Result<Self, String> {
        Ok(Self {
            inner: Arc::new(Inner {
                client: TwentyClient::new(config)?,
                cache: MetadataCache::default(),
            }),
            tool_router: Self::tool_router(),
        })
    }

    async fn resolve(&self, name: &str) -> Result<ObjectMeta, String> {
        self.inner.cache.resolve(&self.inner.client, name).await
    }
}

#[tool_router]
impl TwentyServer {
    #[tool(
        description = "List the active objects (tables) of the Twenty workspace: nameSingular, namePlural, labels, description, isCustom/isSystem. System objects are hidden unless include_system is true. Start here.",
        annotations(title = "List objects", read_only_hint = true, open_world_hint = false)
    )]
    async fn list_objects(
        &self,
        Parameters(args): Parameters<ListObjectsArgs>,
    ) -> Result<Json<ObjectList>, String> {
        let include_system = args.include_system.unwrap_or(false);
        let objects = self
            .inner
            .cache
            .objects(&self.inner.client)
            .await
            .map_err(|e| e.message)?;
        let mut objects: Vec<ObjectSummary> = objects
            .iter()
            .filter(|o| include_system || !o.system())
            .map(summary)
            .collect();
        objects.sort_by(|a, b| a.name_singular.cmp(&b.name_singular));
        let total = objects.len();
        let dropped = fit_items(&mut objects);
        Ok(Json(ObjectList {
            objects,
            note: truncation_note(dropped, total, "objects"),
        }))
    }

    #[tool(
        description = describe_object_description(),
        annotations(title = "Describe object", read_only_hint = true, open_world_hint = false)
    )]
    async fn describe_object(
        &self,
        Parameters(args): Parameters<ObjectArgs>,
    ) -> Result<Json<ObjectDescription>, String> {
        let object = self.resolve(&args.object).await?;
        let mut fields: Vec<FieldSummary> = object
            .fields
            .iter()
            .filter(|f| f.is_active.unwrap_or(true))
            .map(field_summary)
            .collect();
        fields.sort_by(|a, b| {
            a.is_system
                .cmp(&b.is_system)
                .then_with(|| a.name.cmp(&b.name))
        });
        let total = fields.len();
        let dropped = fit_items(&mut fields);
        Ok(Json(ObjectDescription {
            object: summary(&object),
            fields,
            note: truncation_note(dropped, total, "fields"),
        }))
    }

    #[tool(
        description = "Find records of an object with an optional Twenty filter and order_by (syntax in describe_object). Returns {records, total_count, next_cursor}; pass next_cursor back as cursor for the next page. limit 1-60 (default 10); depth 0 (default) or 1; compact true keeps id/label fields only.",
        annotations(title = "Find records", read_only_hint = true, open_world_hint = false)
    )]
    async fn find_records(
        &self,
        Parameters(args): Parameters<FindRecordsArgs>,
    ) -> Result<Json<FindRecordsOutput>, String> {
        let filter = check_param("filter", args.filter.as_deref())?;
        let order_by = check_param("order_by", args.order_by.as_deref())?;
        let cursor = check_param("cursor", args.cursor.as_deref())?;
        let limit = clamp_limit(args.limit).to_string();
        let depth = check_depth(args.depth)?.to_string();
        let compact = args.compact.unwrap_or(false);
        let object = self.resolve(&args.object).await?;
        tracing::debug!(object = %object.name_plural, compact, "find_records");

        let mut query = vec![("limit", limit.as_str()), ("depth", depth.as_str())];
        for (name, value) in [
            ("filter", &filter),
            ("order_by", &order_by),
            ("starting_after", &cursor),
        ] {
            if let Some(v) = value {
                query.push((name, v.as_str()));
            }
        }
        let page = self
            .inner
            .client
            .get(&["rest", &object.name_plural], &query)
            .await
            .map_err(|e| e.message)?;
        let ceiling = SensitivityLevel::from_env()?;
        let mut records = record_list(&page, &object.name_plural)?;
        if compact {
            records = records.iter().map(compact_record).collect();
        }
        let total_count = page.get("totalCount").and_then(Value::as_u64);
        let info = page.get("pageInfo");
        let next_cursor = info
            .and_then(|i| i.get("hasNextPage"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            .then(|| {
                info.and_then(|i| i.get("endCursor"))
                    .and_then(Value::as_str)
            })
            .flatten()
            .map(str::to_owned);

        let returned = records.len();
        let dropped = fit_items(&mut records);
        let mut note = (dropped > 0).then(|| {
            format!(
                "Output truncated to stay under {MAX_OUTPUT_CHARS} characters: showing {} of the {returned} \
                 records in this page. next_cursor skips the omitted ones; retry with a smaller limit or depth 0 to see them.",
                records.len()
            )
        });
        if compact {
            let tip = "compact=true: records keep id and label-like fields only; call get_record for the full body.";
            note = Some(match note {
                Some(n) => format!("{n} {tip}"),
                None => tip.to_owned(),
            });
        }
        let mut withheld = 0;
        for record in &mut records {
            withheld += sensitivity::apply_ceiling_to_value(record, ceiling, &mut None);
        }
        if withheld > 0 {
            let msg = format!(
                "withheld {withheld} contact field(s) (RAFT_SENSITIVITY_CEILING={ceiling})"
            );
            note = Some(match note {
                Some(n) => format!("{n} {msg}"),
                None => msg,
            });
        }
        tracing::info!(
            tool = "find_records",
            allow = true,
            ceiling = %ceiling,
            records = records.len(),
            withheld,
            "find_records"
        );
        Ok(Json(FindRecordsOutput {
            records,
            total_count,
            next_cursor,
            note,
        }))
    }

    #[tool(
        description = "Get one record by id (UUID). depth 0 (default) returns the record's own fields; depth 1 also embeds directly related records.",
        annotations(title = "Get record", read_only_hint = true, open_world_hint = false)
    )]
    async fn get_record(
        &self,
        Parameters(args): Parameters<GetRecordArgs>,
    ) -> Result<Json<RecordOutput>, String> {
        let id = check_uuid(&args.id)?;
        let depth = check_depth(args.depth)?.to_string();
        let object = self.resolve(&args.object).await?;
        tracing::debug!(object = %object.name_plural, "get_record");
        let response = self
            .inner
            .client
            .get(
                &["rest", &object.name_plural, &id],
                &[("depth", depth.as_str())],
            )
            .await
            .map_err(|e| e.message)?;
        let ceiling = SensitivityLevel::from_env()?;
        let mut record = single_record(&response, &object.name_singular)?;
        let mut note = None;
        let withheld = sensitivity::apply_ceiling_to_value(&mut record, ceiling, &mut note);
        tracing::info!(
            tool = "get_record",
            allow = true,
            ceiling = %ceiling,
            withheld,
            "get_record"
        );
        let budget = MAX_OUTPUT_CHARS - 500;
        if json_len(&record) <= budget {
            return Ok(Json(RecordOutput { record, note }));
        }
        let text = serde_json::to_string(&record).unwrap_or_default();
        let trim = format!(
            "The record's JSON is longer than {MAX_OUTPUT_CHARS} characters, so `record` holds a truncated \
             JSON string. Use depth 0 or find_records with a narrower filter."
        );
        Ok(Json(RecordOutput {
            record: Value::String(truncate_chars(&text, budget)),
            note: Some(match note {
                Some(n) => format!("{n} {trim}"),
                None => trim,
            }),
        }))
    }

    #[tool(
        description = "Count the records of an object, optionally matching a Twenty filter (same syntax as find_records).",
        annotations(
            title = "Count records",
            read_only_hint = true,
            open_world_hint = false
        )
    )]
    async fn count_records(
        &self,
        Parameters(args): Parameters<CountRecordsArgs>,
    ) -> Result<Json<CountOutput>, String> {
        let filter = check_param("filter", args.filter.as_deref())?;
        let object = self.resolve(&args.object).await?;
        tracing::debug!(object = %object.name_plural, "count_records");
        let mut query = vec![("limit", "1"), ("depth", "0")];
        if let Some(f) = &filter {
            query.push(("filter", f.as_str()));
        }
        let page = self
            .inner
            .client
            .get(&["rest", &object.name_plural], &query)
            .await
            .map_err(|e| e.message)?;
        let count = page
            .get("totalCount")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                format!(
                    "Twenty did not report how many {} there are",
                    object.name_plural
                )
            })?;
        Ok(Json(CountOutput { count }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for TwentyServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

fn describe_object_description() -> String {
    format!(
        "Describe one object's fields: name, label, type, description, isNullable, isCustom, and the allowed \
         values of SELECT/MULTI_SELECT fields. Use these field names in filters and order_by. {FILTER_HELP}"
    )
}

fn summary(o: &ObjectMeta) -> ObjectSummary {
    ObjectSummary {
        name_singular: o.name_singular.clone(),
        name_plural: o.name_plural.clone(),
        label_singular: o.label_singular.clone(),
        label_plural: o.label_plural.clone(),
        description: o.description.clone().filter(|d| !d.is_empty()),
        is_custom: o.is_custom,
        is_system: o.system(),
    }
}

fn field_summary(f: &FieldMeta) -> FieldSummary {
    let is_select = matches!(f.field_type.as_deref(), Some("SELECT" | "MULTI_SELECT"));
    let options = is_select
        .then(|| f.options.as_ref().and_then(Value::as_array))
        .flatten()
        .map(|items| {
            items
                .iter()
                .filter_map(|o| {
                    Some(SelectOption {
                        value: o.get("value")?.as_str()?.to_owned(),
                        label: o.get("label").and_then(Value::as_str).map(str::to_owned),
                    })
                })
                .collect()
        });
    FieldSummary {
        name: f.name.clone(),
        label: f.label.clone(),
        field_type: f.field_type.clone(),
        description: f.description.clone().filter(|d| !d.is_empty()),
        is_nullable: f.is_nullable,
        is_custom: f.is_custom,
        is_system: f.is_system.unwrap_or(false),
        options,
    }
}

fn truncation_note(dropped: usize, total: usize, what: &str) -> Option<String> {
    (dropped > 0).then(|| {
        format!(
            "Output truncated to stay under {MAX_OUTPUT_CHARS} characters: showing {} of {total} {what}.",
            total - dropped
        )
    })
}

/// `{"data": {"<plural>": [...]}}`; falls back to the only array inside `data`.
fn record_list(page: &Value, plural: &str) -> Result<Vec<Value>, String> {
    let data = page.get("data");
    let list = data.and_then(|d| d.get(plural)).or_else(|| {
        let map = data?.as_object()?;
        let mut arrays = map.values().filter(|v| v.is_array());
        let only = arrays.next()?;
        arrays.next().is_none().then_some(only)
    });
    match list {
        Some(Value::Array(items)) => Ok(items.clone()),
        _ => Err(format!(
            "Twenty returned the {plural} list in an unexpected shape"
        )),
    }
}

/// `{"data": {"<singular>": {...}}}`; falls back to the only object inside `data`.
fn single_record(response: &Value, singular: &str) -> Result<Value, String> {
    let data = response.get("data");
    let record = data.and_then(|d| d.get(singular)).or_else(|| {
        let map = data?.as_object()?;
        (map.len() == 1).then(|| map.values().next()).flatten()
    });
    match record {
        Some(r @ Value::Object(_)) => Ok(r.clone()),
        _ => Err(format!(
            "Twenty returned the {singular} record in an unexpected shape"
        )),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn extracts_record_lists_and_single_records() {
        let page = json!({"data": {"companies": [{"id": "1"}]}});
        assert_eq!(record_list(&page, "companies").unwrap().len(), 1);
        assert_eq!(
            record_list(&json!({"data": {"other": []}}), "companies")
                .unwrap()
                .len(),
            0
        );
        assert!(record_list(&json!({"data": null}), "companies").is_err());
        let one = json!({"data": {"company": {"id": "1"}}});
        assert_eq!(single_record(&one, "company").unwrap()["id"], "1");
        assert_eq!(
            single_record(&json!({"data": {"x": {"id": "2"}}}), "company").unwrap()["id"],
            "2"
        );
        assert!(single_record(&json!({"data": {"company": null}}), "company").is_err());
    }

    #[test]
    fn select_options_only_for_select_fields() {
        let field: FieldMeta = serde_json::from_value(json!({
            "name": "stage", "type": "SELECT",
            "options": [{"value": "NEW", "label": "New", "color": "red"}]
        }))
        .unwrap();
        let s = field_summary(&field);
        assert_eq!(s.options.unwrap()[0].value, "NEW");
        let text: FieldMeta =
            serde_json::from_value(json!({"name": "n", "type": "TEXT", "options": []})).unwrap();
        assert!(field_summary(&text).options.is_none());
    }
}
