//! End-to-end tests: an rmcp client talks to the server over an in-memory duplex, and the server
//! talks to a fake Twenty (wiremock).

use std::time::Duration;

use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, CallToolResult},
    service::RunningService,
};
use serde_json::{Value, json};
use twenty_mcp_rs::{Config, TwentyServer};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path, query_param, query_param_is_missing},
};

const KEY: &str = "test-key-0123456789abcdef";
const ID: &str = "20202020-1c25-4d02-bf25-6aeccf7ea419";

type Client = RunningService<RoleClient, ()>;

fn objects() -> Value {
    json!([
        {
            "nameSingular": "company", "namePlural": "companies",
            "labelSingular": "Company", "labelPlural": "Companies",
            "description": "A company", "isActive": true, "isSystem": false,
            "fields": [
                {"name": "name", "label": "Name", "type": "TEXT", "isNullable": true, "isActive": true, "isSystem": false},
                {"name": "id", "label": "Id", "type": "UUID", "isNullable": false, "isActive": true, "isSystem": true},
                {"name": "tier", "label": "Tier", "type": "SELECT", "isNullable": true, "isActive": true,
                 "options": [{"id": "1", "value": "GOLD", "label": "Gold", "color": "yellow", "position": 0}]},
                {"name": "old", "label": "Old", "type": "TEXT", "isActive": false}
            ]
        },
        {"nameSingular": "person", "namePlural": "people", "isActive": true, "isSystem": false, "fields": []},
        {"nameSingular": "attachment", "namePlural": "attachments", "isActive": true, "isSystem": true, "fields": []},
        {"nameSingular": "archived", "namePlural": "archiveds", "isActive": false, "fields": []}
    ])
}

/// A fake Twenty that answers the metadata call and refuses (expect 0) any non-GET method.
async fn twenty() -> MockServer {
    let server = MockServer::start().await;
    for m in ["POST", "PUT", "PATCH", "DELETE"] {
        Mock::given(method(m))
            .respond_with(ResponseTemplate::new(405))
            .expect(0)
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/rest/metadata/objects"))
        .and(header("authorization", format!("Bearer {KEY}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": objects(),
            "pageInfo": {"hasNextPage": false, "endCursor": "x"},
            "totalCount": 4
        })))
        .mount(&server)
        .await;
    server
}

async fn connect(url: &str) -> Client {
    let config = Config::new(url, KEY, Duration::from_secs(5)).expect("config");
    let server = TwentyServer::new(&config).expect("server");
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    ().serve(client_io).await.expect("client")
}

async fn call(client: &Client, tool: &'static str, args: Value) -> CallToolResult {
    let Value::Object(args) = args else {
        panic!("args must be an object")
    };
    client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(args))
        .await
        .expect("call_tool")
}

fn ok(result: &CallToolResult) -> Value {
    assert_ne!(result.is_error, Some(true), "tool failed: {}", text(result));
    result
        .structured_content
        .clone()
        .expect("structured content")
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn err(result: &CallToolResult) -> String {
    assert_eq!(
        result.is_error,
        Some(true),
        "expected an error, got {}",
        text(result)
    );
    let message = text(result);
    assert!(!message.contains(KEY), "API key leaked: {message}");
    message
}

/// Every request the fake Twenty received was a GET (on top of the `expect(0)` mocks).
async fn assert_only_gets(server: &MockServer) {
    let requests = server.received_requests().await.unwrap_or_default();
    assert!(
        requests.iter().all(|r| r.method.as_str() == "GET"),
        "non-GET request issued"
    );
    server.verify().await;
}

#[tokio::test]
async fn lists_read_only_tools_and_instructions() {
    let twenty = twenty().await;
    let client = connect(&twenty.uri()).await;
    let info = client.peer_info().expect("peer info");
    assert!(
        info.instructions
            .as_deref()
            .unwrap_or_default()
            .contains("Read-only")
    );
    let tools = client.list_all_tools().await.expect("tools");
    let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "count_records",
            "describe_object",
            "find_records",
            "get_record",
            "list_objects"
        ]
    );
    for tool in &tools {
        let a = tool.annotations.as_ref().expect("annotations");
        assert_eq!(a.read_only_hint, Some(true), "{}", tool.name);
        assert_eq!(a.open_world_hint, Some(false), "{}", tool.name);
        assert!(
            tool.output_schema.is_some(),
            "{} has no outputSchema",
            tool.name
        );
    }
    let describe = tools
        .iter()
        .find(|t| t.name == "describe_object")
        .expect("describe");
    let help = describe.description.as_deref().unwrap_or_default();
    assert!(help.contains(r#"name[ilike]:"%acme%""#) && help.contains("createdAt[DescNullsLast]"));
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn list_objects_hides_system_and_inactive() {
    let twenty = twenty().await;
    let client = connect(&twenty.uri()).await;
    let out = ok(&call(&client, "list_objects", json!({})).await);
    let names: Vec<&str> = out["objects"]
        .as_array()
        .expect("objects")
        .iter()
        .filter_map(|o| o["nameSingular"].as_str())
        .collect();
    assert_eq!(names, ["company", "person"]);
    assert_eq!(out["objects"][0]["labelPlural"], "Companies");
    assert!(out["objects"][0].get("fields").is_none());

    let out = ok(&call(&client, "list_objects", json!({"include_system": true})).await);
    assert_eq!(out["objects"].as_array().map(Vec::len), Some(3));
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn legacy_metadata_shape_and_pagination() {
    let twenty = MockServer::start().await;
    let all = objects();
    Mock::given(method("GET"))
        .and(path("/rest/metadata/objects"))
        .and(query_param_is_missing("starting_after"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"objects": [all[0].clone()]},
            "pageInfo": {"hasNextPage": true, "endCursor": "page2"}
        })))
        .expect(1)
        .mount(&twenty)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/metadata/objects"))
        .and(query_param("starting_after", "page2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"objects": [all[1].clone()]},
            "pageInfo": {"hasNextPage": false, "endCursor": null}
        })))
        .expect(1)
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;
    let out = ok(&call(&client, "list_objects", json!({})).await);
    assert_eq!(out["objects"].as_array().map(Vec::len), Some(2));
    // Second call is served from the cache (the mocks expect exactly one hit each).
    ok(&call(&client, "list_objects", json!({})).await);
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn describe_object_by_plural_case_insensitive() {
    let twenty = twenty().await;
    let client = connect(&twenty.uri()).await;
    let out = ok(&call(&client, "describe_object", json!({"object": "COMPANIES"})).await);
    assert_eq!(out["object"]["nameSingular"], "company");
    let fields = out["fields"].as_array().expect("fields");
    let names: Vec<&str> = fields.iter().filter_map(|f| f["name"].as_str()).collect();
    assert_eq!(
        names,
        ["name", "tier", "id"],
        "inactive dropped, system fields last"
    );
    let tier = &fields[1];
    assert_eq!(tier["type"], "SELECT");
    assert_eq!(tier["options"], json!([{"value": "GOLD", "label": "Gold"}]));
    assert!(fields[0].get("options").is_none());
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn find_records_paginates_and_clamps_limit() {
    let twenty = twenty().await;
    let filter = r#"name[ilike]:"%acme corp%""#;
    Mock::given(method("GET"))
        .and(path("/rest/companies"))
        .and(query_param("limit", "60"))
        .and(query_param("depth", "0"))
        .and(query_param("filter", filter))
        .and(query_param("order_by", "createdAt[DescNullsLast]"))
        .and(query_param_is_missing("starting_after"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"companies": [{"id": ID, "name": "Acme Corp"}]},
            "pageInfo": {"hasNextPage": true, "endCursor": "cursor-1"},
            "totalCount": 2
        })))
        .expect(1)
        .mount(&twenty)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/companies"))
        .and(query_param("starting_after", "cursor-1"))
        .and(query_param("limit", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"companies": [{"id": "x", "name": "Acme Corp 2"}]},
            "pageInfo": {"hasNextPage": false, "endCursor": "cursor-2"},
            "totalCount": 2
        })))
        .expect(1)
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;
    let first = ok(&call(
        &client,
        "find_records",
        json!({"object": "company", "filter": filter, "order_by": "createdAt[DescNullsLast]", "limit": 500}),
    )
    .await);
    assert_eq!(first["records"][0]["name"], "Acme Corp");
    assert_eq!(first["total_count"], 2);
    assert_eq!(first["next_cursor"], "cursor-1");

    let second = ok(&call(
        &client,
        "find_records",
        json!({"object": "companies", "cursor": "cursor-1"}),
    )
    .await);
    assert_eq!(second["records"].as_array().map(Vec::len), Some(1));
    assert_eq!(second["next_cursor"], Value::Null);
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn get_record_and_count_records() {
    let twenty = twenty().await;
    Mock::given(method("GET"))
        .and(path(format!("/rest/companies/{ID}")))
        .and(query_param("depth", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"company": {"id": ID, "name": "Acme", "people": []}}
        })))
        .expect(1)
        .mount(&twenty)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/people"))
        .and(query_param("filter", "deletedAt[is]:NULL"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"people": []}, "pageInfo": {"hasNextPage": false}, "totalCount": 42
        })))
        .expect(1)
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;
    let id_upper = ID.to_uppercase();
    let out = ok(&call(
        &client,
        "get_record",
        json!({"object": "Company", "id": id_upper, "depth": 1}),
    )
    .await);
    assert_eq!(out["record"]["name"], "Acme");
    let out = ok(&call(
        &client,
        "count_records",
        json!({"object": "person", "filter": "deletedAt[is]:NULL"}),
    )
    .await);
    assert_eq!(out, json!({"count": 42}));
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn rejects_unknown_object_bad_uuid_bad_depth_and_long_filter() {
    let twenty = twenty().await;
    Mock::given(method("GET"))
        .and(path("/rest/widgets"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&twenty)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/companies/not-a-uuid"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;

    let e = err(&call(&client, "find_records", json!({"object": "widgets"})).await);
    assert!(
        e.contains("Unknown object 'widgets'") && e.contains("company, person"),
        "{e}"
    );

    let e = err(&call(
        &client,
        "get_record",
        json!({"object": "company", "id": "not-a-uuid"}),
    )
    .await);
    assert!(e.contains("not a valid record id"), "{e}");

    let e = err(&call(
        &client,
        "find_records",
        json!({"object": "company", "depth": 2}),
    )
    .await);
    assert!(e.contains("depth must be 0 or 1"), "{e}");

    let long = "a".repeat(1001);
    let e = err(&call(
        &client,
        "count_records",
        json!({"object": "company", "filter": long}),
    )
    .await);
    assert!(e.contains("longer than 1000"), "{e}");
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn redirect_is_not_followed_and_key_not_leaked() {
    let twenty = twenty().await;
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&elsewhere)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/companies"))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "location",
            format!("{}/steal?k={KEY}", elsewhere.uri()).as_str(),
        ))
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;
    let e = err(&call(&client, "find_records", json!({"object": "company"})).await);
    assert!(e.contains("redirect") && e.contains("302"), "{e}");
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
    elsewhere.verify().await;
}

#[tokio::test]
async fn http_errors_are_mapped_and_redacted() {
    let twenty = twenty().await;
    Mock::given(method("GET"))
        .and(path("/rest/companies"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "statusCode": 401, "messages": [format!("Token invalid: {KEY}")], "error": "UNAUTHENTICATED"
        })))
        .mount(&twenty)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/people"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "statusCode": 400, "messages": ["'filter' invalid. eg: price[gte]:10"], "error": "BadRequestException"
        })))
        .mount(&twenty)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/rest/companies/{ID}")))
        .respond_with(
            ResponseTemplate::new(404).set_body_json(json!({"messages": ["Record not found"]})),
        )
        .mount(&twenty)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/rest/people/{ID}")))
        .respond_with(ResponseTemplate::new(503).set_body_string("<html>down</html>"))
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;

    let e = err(&call(&client, "count_records", json!({"object": "company"})).await);
    assert!(
        e.contains("did not accept the API key (HTTP 401): Token invalid: ***"),
        "{e}"
    );
    let e = err(&call(
        &client,
        "find_records",
        json!({"object": "person", "filter": "x"}),
    )
    .await);
    assert!(
        e.contains("HTTP 400") && e.contains("'filter' invalid"),
        "{e}"
    );
    let e = err(&call(
        &client,
        "get_record",
        json!({"object": "company", "id": ID}),
    )
    .await);
    assert!(
        e.contains("HTTP 404") && e.contains("Record not found"),
        "{e}"
    );
    let e = err(&call(&client, "get_record", json!({"object": "person", "id": ID})).await);
    assert!(e.contains("internal error (HTTP 503)"), "{e}");
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

#[tokio::test]
async fn metadata_auth_failure_and_connection_failure() {
    let twenty = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({"messages": ["Missing authentication token"]})),
        )
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;
    let e = err(&call(&client, "list_objects", json!({})).await);
    assert!(
        e.contains("HTTP 403") && e.contains("Missing authentication token"),
        "{e}"
    );
    client.cancel().await.ok();

    // Nothing listens on port 9 (discard) on test machines.
    let client = connect("http://127.0.0.1:9").await;
    let e = err(&call(&client, "describe_object", json!({"object": "company"})).await);
    assert!(
        e.contains("Could not connect") || e.contains("did not answer"),
        "{e}"
    );
    client.cancel().await.ok();
}

#[tokio::test]
async fn large_pages_are_truncated_with_a_note() {
    let twenty = twenty().await;
    let records: Vec<Value> = (0..60)
        .map(|i| json!({"id": i, "blob": "z".repeat(5000)}))
        .collect();
    Mock::given(method("GET"))
        .and(path("/rest/companies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"companies": records},
            "pageInfo": {"hasNextPage": true, "endCursor": "c"},
            "totalCount": 999
        })))
        .mount(&twenty)
        .await;
    let client = connect(&twenty.uri()).await;
    let result = call(
        &client,
        "find_records",
        json!({"object": "company", "limit": 60}),
    )
    .await;
    let out = ok(&result);
    let shown = out["records"].as_array().map(Vec::len).unwrap_or_default();
    assert!(shown > 0 && shown < 60, "{shown}");
    assert!(
        out["note"]
            .as_str()
            .unwrap_or_default()
            .contains("truncated")
    );
    assert!(
        serde_json::to_string(&out)
            .map(|s| s.len())
            .unwrap_or(usize::MAX)
            <= 50_000
    );
    client.cancel().await.ok();
    assert_only_gets(&twenty).await;
}

/// Live smoke test against a real Twenty. Needs TWENTY_API_URL / TWENTY_API_KEY in the
/// environment; run with `cargo test -- --ignored live_`. Prints aggregates only.
#[tokio::test]
#[ignore = "needs a running Twenty and TWENTY_API_URL / TWENTY_API_KEY"]
async fn live_smoke() {
    let config = Config::from_env().expect("TWENTY_API_URL / TWENTY_API_KEY");
    let server = TwentyServer::new(&config).expect("server");
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    let client: Client = ().serve(client_io).await.expect("client");

    let objects = ok(&call(&client, "list_objects", json!({})).await);
    let all = ok(&call(&client, "list_objects", json!({"include_system": true})).await);
    let n = |v: &Value, k: &str| v[k].as_array().map(Vec::len).unwrap_or_default();
    eprintln!(
        "live: list_objects -> {} objects ({} incl. system)",
        n(&objects, "objects"),
        n(&all, "objects")
    );

    let (mut fields, mut selects) = (0, 0);
    for object in all["objects"].as_array().into_iter().flatten() {
        let name = object["namePlural"].as_str().unwrap_or_default();
        let out = ok(&call(&client, "describe_object", json!({ "object": name })).await);
        fields += n(&out, "fields");
        selects += out["fields"]
            .as_array()
            .map(|f| f.iter().filter(|x| x.get("options").is_some()).count())
            .unwrap_or_default();
    }
    eprintln!("live: describe_object on every object -> {fields} fields, {selects} with options");

    for object in ["company", "person"] {
        let page = ok(&call(
            &client,
            "find_records",
            json!({"object": object, "limit": 5}),
        )
        .await);
        let deep = ok(&call(
            &client,
            "find_records",
            json!({"object": object, "limit": 2, "depth": 1}),
        )
        .await);
        let count = ok(&call(&client, "count_records", json!({"object": object})).await);
        eprintln!(
            "live: {object}: find_records -> {} records, total_count {}, next_cursor {}; depth=1 -> {} records; count_records -> {}",
            n(&page, "records"),
            page["total_count"],
            if page["next_cursor"].is_string() {
                "present"
            } else {
                "null"
            },
            n(&deep, "records"),
            count["count"]
        );
        assert_eq!(page["total_count"], count["count"]);
        if let Some(cursor) = page["next_cursor"].as_str() {
            let next = ok(&call(
                &client,
                "find_records",
                json!({"object": object, "limit": 5, "cursor": cursor}),
            )
            .await);
            let first_ids: Vec<&Value> = page["records"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| &r["id"])
                .collect();
            let overlap = next["records"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| first_ids.contains(&&r["id"]))
                .count();
            eprintln!(
                "live: {object}: page 2 -> {} records, overlap with page 1: {overlap}",
                n(&next, "records")
            );
            assert_eq!(overlap, 0);
        }
        if let Some(id) = page["records"][0]["id"].as_str() {
            let one = ok(&call(&client, "get_record", json!({"object": object, "id": id})).await);
            let deep_one = ok(&call(
                &client,
                "get_record",
                json!({"object": object, "id": id, "depth": 1}),
            )
            .await);
            let keys = |v: &Value| v["record"].as_object().map(|o| o.len()).unwrap_or_default();
            eprintln!(
                "live: {object}: get_record -> {} keys (depth 0), {} keys (depth 1)",
                keys(&one),
                keys(&deep_one)
            );
            assert_eq!(one["record"]["id"], id);
        }
    }

    for filter in [
        r#"name[ilike]:"%a%""#,
        r#"and(deletedAt[is]:NULL,createdAt[gte]:"2020-01-01")"#,
        r#"or(name[ilike]:"%a%",name[ilike]:"%e%")"#,
        r#"not(name[ilike]:"%a b%")"#,
        "deletedAt[is]:NULL",
        "annualRevenue.amountMicros[gte]:0",
        r#"domainName.primaryLinkUrl[ilike]:"%.com%""#,
    ] {
        let out = ok(&call(
            &client,
            "count_records",
            json!({"object": "company", "filter": filter}),
        )
        .await);
        eprintln!("live: company filter {filter} -> count {}", out["count"]);
    }
    for filter in [
        r#"emails.primaryEmail[eq]:"x@y.com""#,
        r#"name.firstName[ilike]:"%a%""#,
    ] {
        let out = ok(&call(
            &client,
            "count_records",
            json!({"object": "people", "filter": filter}),
        )
        .await);
        eprintln!("live: person filter {filter} -> count {}", out["count"]);
    }
    for order_by in [
        "createdAt[DescNullsLast]",
        "name[AscNullsFirst],createdAt[DescNullsLast]",
    ] {
        let out = ok(&call(
            &client,
            "find_records",
            json!({"object": "company", "limit": 3, "order_by": order_by}),
        )
        .await);
        eprintln!(
            "live: order_by {order_by} -> {} records",
            n(&out, "records")
        );
    }

    let e = err(&call(
        &client,
        "find_records",
        json!({"object": "nonexistentthing"}),
    )
    .await);
    eprintln!(
        "live: unknown object rejected: {}",
        e.starts_with("Unknown object")
    );
    let e = err(&call(
        &client,
        "find_records",
        json!({"object": "company", "filter": "nope[eq]:1"}),
    )
    .await);
    eprintln!(
        "live: bad filter field -> {}",
        e.chars().take(80).collect::<String>()
    );
    let e = err(&call(
        &client,
        "get_record",
        json!({"object": "company", "id": "00000000-0000-4000-8000-000000000000"}),
    )
    .await);
    eprintln!("live: missing record -> {e}");
    client.cancel().await.ok();
}
