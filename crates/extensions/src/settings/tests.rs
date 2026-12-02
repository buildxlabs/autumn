use std::time::{Duration, UNIX_EPOCH};

use serde_json::json;

use super::*;
use crate::{Packages, manifest::SelectOption};

const ORIGIN: &str = "https://example.org/index.json";

fn field(key: &str, kind: SettingKind) -> SettingField {
    SettingField {
        key: key.to_owned(),
        label: key.to_owned(),
        description: None,
        required: false,
        kind,
    }
}

fn required(mut field: SettingField) -> SettingField {
    field.required = true;
    field
}

fn text(value: &str) -> SettingValue {
    SettingValue::Text(value.to_owned())
}

fn select(options: &[&str], default: Option<&str>) -> SettingKind {
    SettingKind::Select {
        options: options
            .iter()
            .map(|value| SelectOption {
                value: (*value).to_owned(),
                label: (*value).to_owned(),
            })
            .collect(),
        default: default.map(str::to_owned),
    }
}

fn number(min: Option<f64>, max: Option<f64>) -> SettingKind {
    SettingKind::Number {
        min,
        max,
        integer: false,
        default: None,
    }
}

fn whole(min: Option<f64>, max: Option<f64>) -> SettingKind {
    SettingKind::Number {
        min,
        max,
        integer: true,
        default: None,
    }
}

#[test]
fn values_are_checked_against_their_field() {
    let cases = [
        (SettingKind::Text { default: None }, text("x"), Ok(())),
        (
            SettingKind::Text { default: None },
            SettingValue::Number(1.0),
            Err("expected a string"),
        ),
        (
            whole(Some(1.0), Some(10.0)),
            SettingValue::Number(5.0),
            Ok(()),
        ),
        (
            whole(Some(1.0), Some(10.0)),
            SettingValue::Number(0.0),
            Err("must be at least 1"),
        ),
        (
            whole(Some(1.0), Some(10.0)),
            SettingValue::Number(11.0),
            Err("must be at most 10"),
        ),
        (
            whole(None, None),
            SettingValue::Number(1.5),
            Err("must be a whole number"),
        ),
        (number(None, None), SettingValue::Number(1.5), Ok(())),
        (
            number(None, None),
            SettingValue::Number(f64::NAN),
            Err("must be a finite number"),
        ),
        (number(None, None), text("1"), Err("expected a number")),
        (
            SettingKind::Toggle { default: None },
            SettingValue::Bool(true),
            Ok(()),
        ),
        (
            SettingKind::Toggle { default: None },
            text("true"),
            Err("expected true or false"),
        ),
        (select(&["fast", "slow"], None), text("slow"), Ok(())),
        (
            select(&["fast", "slow"], None),
            text("medium"),
            Err("must be one of fast, slow"),
        ),
        (SettingKind::Secret, text("hunter22"), Ok(())),
        (SettingKind::Secret, text(""), Err("must not be empty")),
        (
            SettingKind::Secret,
            SettingValue::Bool(true),
            Err("expected a string"),
        ),
    ];
    for (kind, value, want) in cases {
        let got = validate(&field("k", kind.clone()), &value);
        assert_eq!(got, want.map_err(str::to_owned), "{kind:?} with {value:?}");
    }
}

fn values(pairs: &[(&str, SettingValue)]) -> BTreeMap<String, SettingValue> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

#[test]
fn a_required_field_with_a_default_does_not_need_input() {
    use crate::settings::needs_input;

    let with_default = required(field(
        "limit",
        SettingKind::Number {
            min: None,
            max: None,
            integer: false,
            default: Some(5.0),
        },
    ));
    let without_default = required(field("token", SettingKind::Text { default: None }));
    assert!(!needs_input(&with_default));
    assert!(needs_input(&without_default));
}

#[test]
fn migration_matches_keys_by_key_and_type() {
    let old = [
        field("kept", SettingKind::Text { default: None }),
        field("removed", SettingKind::Text { default: None }),
        field("retyped", SettingKind::Text { default: None }),
        field("mode", select(&["a", "b"], None)),
        field("dropped_option", select(&["a", "b"], None)),
        field("token", SettingKind::Secret),
        field("old_token", SettingKind::Secret),
        field("secret_to_text", SettingKind::Secret),
    ];
    let new = [
        field("kept", SettingKind::Text { default: None }),
        field("retyped", number(None, None)),
        field("mode", select(&["a", "b", "c"], None)),
        field("dropped_option", select(&["a"], None)),
        field("token", SettingKind::Secret),
        field("secret_to_text", SettingKind::Text { default: None }),
        field(
            "added",
            SettingKind::Toggle {
                default: Some(true),
            },
        ),
        required(field("needed", SettingKind::Text { default: None })),
    ];
    let saved = values(&[
        ("kept", text("x")),
        ("removed", text("y")),
        ("retyped", text("z")),
        ("mode", text("b")),
        ("dropped_option", text("b")),
    ]);

    let plan = plan_migration(&old, &new, saved);
    assert_eq!(
        plan.values,
        values(&[("kept", text("x")), ("mode", text("b"))]),
        "matching keys keep their values; removed, retyped and no-longer-valid ones go"
    );
    assert_eq!(
        plan.delete_secrets,
        ["old_token", "secret_to_text"],
        "a pruned or retyped secret loses its keychain entry; a kept one stays"
    );
}

#[test]
fn a_number_outside_new_bounds_is_cleared() {
    let old = [field("limit", number(None, None))];
    let new = [field("limit", number(None, Some(5.0)))];
    let plan = plan_migration(&old, &new, values(&[("limit", SettingValue::Number(9.0))]));
    assert!(plan.values.is_empty(), "{plan:?}");
}

fn manifest(settings: &serde_json::Value) -> String {
    json!({
        "id": "conf-ext",
        "name": "Configured",
        "author": "someone",
        "version": "1.0.0",
        "api_version": 1,
        "type": "torrent-provider",
        "runtime": "luau",
        "permissions": { "hosts": ["example.org"] },
        "payload": "return { search = function() return {} end }",
        "settings": settings,
    })
    .to_string()
}

async fn installed(
    settings: &serde_json::Value,
    keychain: Arc<dyn SecretStore>,
) -> (tempfile::TempDir, Db, ExtensionSettings) {
    let dir = tempfile::tempdir().expect("a temp directory");
    let db = Db::open(&dir.path().join("autumn.db"))
        .await
        .expect("the database");
    Packages::new(&db)
        .install(
            &manifest(settings),
            ORIGIN,
            UNIX_EPOCH + Duration::from_secs(1),
        )
        .await
        .expect("the package installs");
    let store = ExtensionSettings::new(db.clone(), keychain);
    (dir, db, store)
}

fn id() -> ExtensionId {
    ExtensionId::new("conf-ext")
}

fn set(key: &str, value: SettingValue) -> (String, SettingChange) {
    (key.to_owned(), SettingChange::Set(value))
}

#[tokio::test]
async fn secrets_round_trip_through_the_keychain_only() {
    let keychain = Arc::new(MemoryKeychain::default());
    let schema = json!([
        { "key": "api_key", "label": "API key", "type": "secret", "required": true },
        { "key": "mode", "label": "Mode", "type": "text" },
    ]);
    let (_dir, db, store) = installed(&schema, Arc::<MemoryKeychain>::clone(&keychain)).await;
    assert!(store.needs_configuration(&id()).await.expect("readiness"));

    store
        .save(
            &id(),
            vec![set("api_key", text("hunter22")), set("mode", text("fast"))],
        )
        .await
        .expect("saved");
    assert!(!store.needs_configuration(&id()).await.expect("readiness"));
    let view = store.view(&id()).await.expect("the view");
    let states: Vec<_> = view
        .fields
        .iter()
        .map(|(field, state)| (field.key.as_str(), state))
        .collect();
    assert_eq!(
        states,
        [
            ("api_key", &SettingState::SecretSet),
            ("mode", &SettingState::Value(text("fast")))
        ],
        "a secret is reported as set, never read back"
    );
    assert_eq!(keychain.accounts(), ["ext:conf-ext:api_key"]);
    let stored = db.extension_settings().values(&id()).await.expect("rows");
    assert!(
        stored.values().all(|value| !value.contains("hunter22")) && !stored.contains_key("api_key"),
        "the secret never reaches SQLite: {stored:?}"
    );

    let snapshot = store.take_snapshot(&id()).await.expect("snapshot");
    assert!(matches!(
        snapshot.get("api_key"),
        Some(Snapshot::Value(SettingValue::Text(secret))) if secret == "hunter22"
    ));
    assert_eq!(snapshot.secrets(), ["hunter22"], "fed to log redaction");

    store.forget(&id()).await.expect("forget");
    assert!(
        keychain.accounts().is_empty(),
        "uninstall deletes the entry"
    );
}

#[tokio::test]
async fn a_broken_keychain_refuses_secrets_but_not_other_settings() {
    let schema = json!([
        { "key": "api_key", "label": "API key", "type": "secret", "required": true },
        { "key": "mode", "label": "Mode", "type": "text" },
    ]);
    let (_dir, _db, store) = installed(&schema, Arc::new(MemoryKeychain::broken())).await;

    let error = store
        .save(&id(), vec![set("api_key", text("hunter22"))])
        .await
        .expect_err("no keychain");
    assert_eq!(
        error.to_string(),
        "api_key: the OS keychain failed: no keychain is available"
    );
    assert!(store.needs_configuration(&id()).await.expect("readiness"));
    store
        .save(&id(), vec![set("mode", text("fast"))])
        .await
        .expect("non-secret settings still save");

    let snapshot = store.take_snapshot(&id()).await.expect("snapshot");
    assert!(
        matches!(snapshot.get("api_key"), Some(Snapshot::Unreadable(message)) if message.contains("no keychain")),
        "get raises keychain"
    );
}

#[tokio::test]
async fn saves_are_checked_before_anything_is_written() {
    let schema = json!([
        { "key": "limit", "label": "Limit", "type": "number", "max": 10, "required": true },
        { "key": "name", "label": "Name", "type": "text", "default": "anon" },
    ]);
    let (_dir, _db, store) = installed(&schema, Arc::new(MemoryKeychain::default())).await;

    let error = store
        .save(
            &id(),
            vec![
                set("name", text("bob")),
                set("limit", SettingValue::Number(11.0)),
            ],
        )
        .await
        .expect_err("over the max");
    assert_eq!(error.to_string(), "limit: must be at most 10");
    let error = store
        .save(&id(), vec![set("nope", text("x"))])
        .await
        .expect_err("undeclared");
    assert_eq!(
        error.to_string(),
        "nope: no setting with this key is declared in the manifest"
    );
    let view = store.view(&id()).await.expect("the view");
    assert!(
        view.fields
            .iter()
            .all(|(_, state)| *state == SettingState::Unset),
        "the refused save wrote nothing: {view:?}"
    );

    store
        .save(&id(), vec![set("limit", SettingValue::Number(3.0))])
        .await
        .expect("saved");
    let error = store
        .save(&id(), vec![("limit".to_owned(), SettingChange::Clear)])
        .await
        .expect_err("required");
    assert_eq!(error.to_string(), "limit: is required and can't be cleared");

    let snapshot = store.take_snapshot(&id()).await.expect("snapshot");
    assert!(
        matches!(
            snapshot.get("name"),
            Some(Snapshot::Value(SettingValue::Text(name))) if name == "anon"
        ),
        "an unset field reads as its default"
    );
    assert!(snapshot.get("nope").is_none());
}

#[tokio::test]
async fn migrate_prunes_values_and_secrets() {
    let keychain = Arc::new(MemoryKeychain::default());
    let schema = json!([
        { "key": "token", "label": "Token", "type": "secret" },
        { "key": "mode", "label": "Mode", "type": "text" },
    ]);
    let (_dir, db, store) = installed(&schema, Arc::<MemoryKeychain>::clone(&keychain)).await;
    store
        .save(
            &id(),
            vec![set("token", text("hunter22")), set("mode", text("fast"))],
        )
        .await
        .expect("saved");

    let old = store.fields(&id()).await.expect("fields");
    let new = [field("mode", number(None, None))];
    store.migrate(&id(), &old, &new).await.expect("migrated");
    assert!(
        keychain.accounts().is_empty(),
        "the dropped secret is deleted"
    );
    assert!(
        db.extension_settings()
            .values(&id())
            .await
            .expect("rows")
            .is_empty()
    );
}

#[tokio::test]
async fn lan_hosts_are_validated_and_reach_the_snapshot() {
    let (_dir, _db, store) = installed(&json!([]), Arc::new(MemoryKeychain::default())).await;
    store
        .add_lan_host(&id(), " nas.local:8080 ")
        .await
        .expect("added");
    let error = store
        .add_lan_host(&id(), "nas.local:http")
        .await
        .expect_err("bad port");
    assert!(error.to_string().starts_with("lan_hosts: "), "{error}");
    assert_eq!(
        store.view(&id()).await.expect("view").lan_hosts,
        ["nas.local:8080"]
    );
    assert_eq!(
        store
            .take_snapshot(&id())
            .await
            .expect("snapshot")
            .lan()
            .len(),
        1
    );

    store
        .remove_lan_host(&id(), "nas.local:8080")
        .await
        .expect("removed");
    assert_eq!(
        store.view(&id()).await.expect("view").lan_hosts,
        Vec::<String>::new()
    );
}
