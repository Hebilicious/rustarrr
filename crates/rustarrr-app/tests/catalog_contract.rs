use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use acid_cat_core::{Kind, Outcome, Session};
use rustarrr_app::surfaces::{TARGET_API, TARGET_CLI, TARGET_MCP};
use rustarrr_app::{
    AppContext, AuthContext, SCOPE_ADMIN, SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, build_app,
    render_catalog, render_config_schema,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const PUBLIC_CAPABILITIES: [&str; 28] = [
    "title.find",
    "title.get",
    "library.add",
    "library.list",
    "library.status",
    "library.remove",
    "library.import",
    "download.list",
    "download.releases",
    "download.grab",
    "download.magnet",
    "download.cancel",
    "stream.find",
    "indexer.add",
    "indexer.list",
    "indexer.test",
    "indexer.search",
    "subtitle.find",
    "subtitle.get",
    "subtitle.sync",
    "subtitle.check",
    "profile.list",
    "profile.set",
    "policy.list",
    "policy.set",
    "health.get",
    "migrate.import",
    "shadow.diff",
];

const CLI_ONLY_CAPABILITIES: [&str; 2] = ["daemon.serve", "daemon.mcp"];

const ALL_EVENTS: [&str; 8] = [
    "release.grabbed",
    "download.progressed",
    "download.completed",
    "download.failed",
    "library.imported",
    "library.ready",
    "episode.aired",
    "health.changed",
];

fn committed_catalog_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../catalog/rustarrr.acidcat.json")
}

fn committed_config_schema_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../catalog/rustarrr.config.schema.json")
}

#[test]
fn config_schema_renders_deterministically_and_matches_committed_json() {
    let first = render_config_schema().expect("first config schema render");
    let second = render_config_schema().expect("second config schema render");
    assert_eq!(
        first, second,
        "config schema rendering must be deterministic"
    );

    let committed = std::fs::read_to_string(committed_config_schema_path())
        .expect("read committed catalog/rustarrr.config.schema.json");
    assert_eq!(
        first, committed,
        "rendered config schema must match committed catalog/rustarrr.config.schema.json byte-for-byte"
    );
}

#[test]
fn catalog_renders_deterministically_and_matches_committed_json() {
    let first = render_catalog().expect("first render");
    let second = render_catalog().expect("second render");
    assert_eq!(first, second, "catalog rendering must be deterministic");

    let committed = std::fs::read_to_string(committed_catalog_path())
        .expect("read committed catalog/rustarrr.acidcat.json");
    assert_eq!(
        first, committed,
        "rendered catalog must match committed catalog/rustarrr.acidcat.json byte-for-byte"
    );
}

#[test]
fn catalog_contains_all_prd_capabilities_events_hints_audiences_and_tagged_failures() {
    let raw = render_catalog().expect("render catalog");
    let doc: Value = serde_json::from_str(&raw).expect("parse rendered catalog");
    let defs = doc["$defs"].as_object().expect("$defs must be object");

    let scopes: BTreeSet<&str> = doc["scopes"]
        .as_array()
        .expect("scopes array")
        .iter()
        .map(|value| value.as_str().expect("scope string"))
        .collect();
    assert_eq!(
        scopes,
        BTreeSet::from([SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, SCOPE_ADMIN])
    );

    assert_eq!(
        doc["targets"][TARGET_MCP]["options"]["mcp"]["skills"],
        json!(["rustarrr"])
    );

    let capabilities = doc["capabilities"]
        .as_object()
        .expect("capabilities object");
    let expected_caps: BTreeSet<&str> = PUBLIC_CAPABILITIES
        .iter()
        .chain(CLI_ONLY_CAPABILITIES.iter())
        .copied()
        .collect();
    let actual_caps: BTreeSet<&str> = capabilities.keys().map(String::as_str).collect();
    assert_eq!(actual_caps, expected_caps);

    for (id, cap) in capabilities {
        let description = cap["description"].as_str().expect("description string");
        assert!(!description.is_empty(), "{id} must have a description");

        assert!(cap.get("access").is_some(), "{id} must declare access");

        let audience: BTreeSet<&str> = cap["audience"]
            .as_array()
            .expect("audience array")
            .iter()
            .map(|value| value.as_str().expect("target name"))
            .collect();
        if CLI_ONLY_CAPABILITIES.contains(&id.as_str()) {
            assert_eq!(
                audience,
                BTreeSet::from([TARGET_CLI]),
                "{id} must only belong to cli target"
            );
        } else {
            assert_eq!(
                audience,
                BTreeSet::from([TARGET_CLI, TARGET_MCP, TARGET_API]),
                "{id} must declare explicit cli/mcp/api audience"
            );
        }

        let is_read_only = cap.get("readOnly").and_then(Value::as_bool) == Some(true);
        if !is_read_only {
            assert!(
                cap.get("destructive").and_then(Value::as_bool).is_some(),
                "{id} must declare destructive hint"
            );
            assert!(
                cap.get("idempotent").and_then(Value::as_bool).is_some(),
                "{id} must declare idempotent hint"
            );
        }

        let failures = cap["failures"]
            .as_object()
            .unwrap_or_else(|| panic!("{id} must declare failures"));
        assert!(
            !failures.is_empty(),
            "{id} must declare at least one failure"
        );
        for (tag, schema) in failures {
            let resolved = resolve_schema(schema, defs);
            assert_eq!(
                resolved["properties"]["_tag"]["const"].as_str(),
                Some(tag.as_str()),
                "{id} failure {tag} must carry _tag const"
            );
        }
    }

    let events = doc["events"].as_object().expect("events object");
    let expected_events: BTreeSet<&str> = ALL_EVENTS.into_iter().collect();
    let actual_events: BTreeSet<&str> = events.keys().map(String::as_str).collect();
    assert_eq!(actual_events, expected_events);

    for (id, event) in events {
        assert!(event.get("access").is_some(), "{id} must declare access");
        let audience: BTreeSet<&str> = event["audience"]
            .as_array()
            .expect("event audience array")
            .iter()
            .map(|value| value.as_str().expect("target name"))
            .collect();
        assert_eq!(
            audience,
            BTreeSet::from([TARGET_CLI, TARGET_MCP, TARGET_API])
        );
        let input = resolve_schema(&event["input"], defs);
        assert_eq!(input["type"], "object", "{id} input must be an object");
        let payload = resolve_schema(&event["payload"], defs);
        assert_eq!(payload["type"], "object", "{id} payload must be an object");
    }
}

#[tokio::test]
async fn scopes_enforce_public_read_write_and_admin_access() {
    let app = build_app().expect("build app");
    let base = AppContext::in_memory().await.expect("in-memory context");
    let cancel = CancellationToken::new();

    let anon = Arc::new(base.with_auth(AuthContext::with_scopes(None, Vec::<String>::new())));
    let anon_session = Session::open(&app, TARGET_API, anon);
    assert!(matches!(
        anon_session.invoke("health.get", json!({}), &cancel).await,
        Outcome::Value(_)
    ));
    assert!(matches!(
        anon_session
            .invoke("library.list", json!({}), &cancel)
            .await,
        Outcome::CallFailure(failure) if failure.kind == Kind::Unauthenticated
    ));
    anon_session.close();

    let reader = Arc::new(base.with_auth(AuthContext::with_scopes(
        Some("reader".to_owned()),
        [SCOPE_MEDIA_READ],
    )));
    let reader_session = Session::open(&app, TARGET_API, reader);
    assert!(matches!(
        reader_session
            .invoke("library.list", json!({}), &cancel)
            .await,
        Outcome::Value(_)
    ));
    assert!(matches!(
        reader_session
            .invoke(
                "library.add",
                json!({ "titleId": "t-denied", "kind": "movie", "name": "Denied" }),
                &cancel,
            )
            .await,
        Outcome::CallFailure(failure) if failure.kind == Kind::Forbidden
    ));
    assert!(matches!(
        reader_session
            .invoke(
                "indexer.add",
                json!({ "name": "Denied", "definition": "torznab" }),
                &cancel,
            )
            .await,
        Outcome::CallFailure(failure) if failure.kind == Kind::Forbidden
    ));
    reader_session.close();
}

fn resolve_schema<'a>(schema: &'a Value, defs: &'a serde_json::Map<String, Value>) -> &'a Value {
    schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| reference.strip_prefix("#/$defs/"))
        .and_then(|name| defs.get(name))
        .unwrap_or(schema)
}
