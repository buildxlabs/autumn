use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::UNIX_EPOCH,
};

use axum::{Router, extract::State, routing::get};
use net::GuardedClient;
use serde_json::json;
use tokio::net::TcpListener;

use super::*;
use crate::{
    InstallOutcome, InstallSource, MemoryKeychain, SettingChange, SettingValue,
    manifest::SettingKind,
};

fn version(text: &str) -> Version {
    Version::parse(text).expect("a version")
}

#[test]
fn only_a_strictly_higher_precedence_is_newer() {
    let installed = version("1.2.0");
    for (candidate, newer) in [
        ("1.3.0", true),
        ("2.0.0", true),
        ("1.2.0", false),
        ("1.1.9", false),
        ("1.2.0+build.7", false),
        ("1.2.1-beta", true),
        ("1.2.0-rc.1", false),
    ] {
        assert_eq!(
            is_newer(&installed, &version(candidate)),
            newer,
            "{candidate}"
        );
    }
}

#[test]
fn a_widened_host_is_a_permission_change() {
    let strings = |hosts: &[&str]| {
        hosts
            .iter()
            .map(|host| (*host).to_owned())
            .collect::<Vec<_>>()
    };
    let diff = host_diff(
        &strings(&["api.example.org", "old.example.net"]),
        &strings(&["*.example.org", "new.example.com"]),
    );
    assert_eq!(
        diff.widened,
        [("api.example.org".to_owned(), "*.example.org".to_owned())]
    );
    assert_eq!(diff.added, ["new.example.com"]);
    assert_eq!(diff.removed, ["old.example.net"]);
}

fn optional(key: &str, kind: SettingKind) -> SettingField {
    SettingField {
        key: key.to_owned(),
        label: key.to_owned(),
        description: None,
        required: false,
        kind,
    }
}

fn required(key: &str, kind: SettingKind) -> SettingField {
    SettingField {
        required: true,
        ..optional(key, kind)
    }
}

#[test]
fn the_settings_diff_names_every_change() {
    let text = || SettingKind::Text { default: None };
    let old = [
        optional("kept", text()),
        optional("gone", text()),
        optional("retyped", text()),
        optional("token", SettingKind::Secret),
    ];
    let new = [
        optional("kept", text()),
        optional("retyped", SettingKind::Toggle { default: None }),
        required("needed", text()),
        optional("optional", text()),
    ];
    let diff = settings_diff(&old, &new);
    assert_eq!(diff.added_required, ["needed"]);
    assert_eq!(diff.removed, ["gone", "token"]);
    assert_eq!(diff.retyped, ["retyped"]);
    assert_eq!(diff.secrets_cleared, ["token"]);
}

fn manifest(version: &str, hosts: &[&str], settings: &Value, row: &str) -> Value {
    json!({
        "id": "up-ext", "name": "Updatable", "author": "someone", "version": version,
        "api_version": 1, "type": "torrent-provider", "runtime": "luau",
        "permissions": { "hosts": hosts },
        "notes": format!("notes for {version}"),
        "settings": settings,
        "payload": format!("return {{ search = function() return {{ {{ name = \"{row}\" }} }} end }}"),
    })
}

fn v1() -> Value {
    manifest(
        "1.0.0",
        &["api.example.org"],
        &json!([
            { "key": "mode", "label": "Mode", "type": "text" },
            { "key": "token", "label": "Token", "type": "secret" },
        ]),
        "one",
    )
}

fn v2() -> Value {
    manifest(
        "2.0.0",
        &["*.example.org"],
        &json!([{ "key": "mode", "label": "Mode", "type": "text" }]),
        "two",
    )
}

struct Fixture {
    _dir: tempfile::TempDir,
    db: Db,
    path: std::path::PathBuf,
    keychain: Arc<MemoryKeychain>,
    repositories: Repositories,
    settings: ExtensionSettings,
    updates: Updates,
    index: Arc<Mutex<String>>,
    url: String,
}

fn index(entries: &[Value]) -> String {
    json!({ "schema_version": 1, "name": "Fixture repo", "extensions": entries }).to_string()
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// A repository serving v1, with v1 installed from it, `mode` and `token`
/// set.
async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("a temp directory");
    let path = dir.path().join("autumn.db");
    let db = Db::open(&path).await.expect("the database");
    let served = Arc::new(Mutex::new(index(&[v1()])));
    let app = Router::new()
        .route(
            "/index.json",
            get(|State(index): State<Arc<Mutex<String>>>| async move {
                index.lock().expect("lock").clone()
            }),
        )
        .with_state(Arc::clone(&served));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("a port");
    let port = listener.local_addr().expect("an address").port();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the server") });
    let url = format!("http://repo.test:{port}/index.json");
    let http = GuardedClient::builder()
        .allow_loopback()
        .static_dns([("repo.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])])
        .build()
        .expect("the client");
    let repositories = Repositories::new(db.clone(), http).allow_http();
    let keychain = Arc::new(MemoryKeychain::default());
    let settings = ExtensionSettings::new(db.clone(), Arc::<MemoryKeychain>::clone(&keychain));
    repositories.add(&url, at(1)).await.expect("added");
    let outcome = repositories
        .prepare(InstallSource::Entry {
            repository: url.clone(),
            id: "up-ext".to_owned(),
        })
        .await
        .expect("prepared");
    let prepared = match outcome {
        InstallOutcome::Ready(prepared) => Some(prepared),
        InstallOutcome::NeedsReplace { .. } => None,
    }
    .expect("nothing is installed yet, so it is ready");
    repositories
        .commit(&prepared, at(2))
        .await
        .expect("installed");
    let id = ExtensionId::new("up-ext");
    settings
        .save(
            &id,
            vec![
                (
                    "mode".to_owned(),
                    SettingChange::Set(SettingValue::Text("fast".to_owned())),
                ),
                (
                    "token".to_owned(),
                    SettingChange::Set(SettingValue::Text("hunter22".to_owned())),
                ),
            ],
        )
        .await
        .expect("saved");
    Fixture {
        updates: Updates::new(db.clone(), repositories.clone(), settings.clone()),
        _dir: dir,
        db,
        path,
        keychain,
        repositories,
        settings,
        index: served,
        url,
    }
}

fn id() -> ExtensionId {
    ExtensionId::new("up-ext")
}

impl Fixture {
    fn serve(&self, entries: &[Value]) {
        *self.index.lock().expect("lock") = index(entries);
    }

    async fn state(&self) -> UpdateState {
        let checks = self.updates.check(at(10)).await.expect("checked");
        checks
            .into_iter()
            .find(|check| check.id == id())
            .map(|check| check.state)
            .expect("the extension is checked")
    }

    async fn version(&self) -> String {
        Packages::new(&self.db)
            .runnable()
            .await
            .expect("runnable")
            .into_iter()
            .find(|source| source.id == id())
            .map(|source| source.version)
            .expect("runnable")
    }

    async fn mode(&self) -> Option<SettingValue> {
        let view = self.settings.view(&id()).await.expect("the form");
        view.fields
            .into_iter()
            .find(|(field, _)| field.key == "mode")
            .and_then(|(_, state)| match state {
                crate::SettingState::Value(value) => Some(value),
                _ => None,
            })
    }
}

#[tokio::test]
async fn equal_and_lower_versions_are_not_offered_and_incompatible_ones_are_flagged() {
    let fixture = fixture().await;
    assert_eq!(fixture.state().await, UpdateState::UpToDate);
    fixture.serve(&[with(v1(), "version", "1.0.0+build.2".into())]);
    assert_eq!(fixture.state().await, UpdateState::UpToDate);
    fixture.serve(&[with(v1(), "version", "0.9.0".into())]);
    assert_eq!(fixture.state().await, UpdateState::UpToDate);
    fixture.serve(&[with(v2(), "min_app_version", "99.0.0".into())]);
    assert_eq!(
        fixture.state().await,
        UpdateState::Incompatible {
            version: "2.0.0".to_owned(),
            reason: "2.0.0 needs a newer Autumn".to_owned()
        }
    );
    assert!(fixture.updates.pending().is_empty(), "never offered");
}

fn with(mut entry: Value, key: &str, value: Value) -> Value {
    if let Value::Object(object) = &mut entry {
        object.insert(key.to_owned(), value);
    }
    entry
}

#[tokio::test]
async fn an_offer_is_reviewed_applied_and_rolled_back() {
    let fixture = fixture().await;
    fixture.serve(&[v2()]);
    assert_eq!(
        fixture.state().await,
        UpdateState::Offered {
            version: "2.0.0".to_owned()
        }
    );
    assert_eq!(fixture.updates.pending(), [(id(), "2.0.0".to_owned())]);

    let review = fixture.updates.review(&id()).await.expect("the review");
    assert_eq!(
        (review.from_version.as_str(), review.to_version.as_str()),
        ("1.0.0", "2.0.0")
    );
    assert_eq!(review.notes.as_deref(), Some("notes for 2.0.0"));
    assert_eq!(
        review.hosts.widened,
        [("api.example.org".to_owned(), "*.example.org".to_owned())]
    );
    assert_eq!(review.settings.secrets_cleared, ["token"]);
    assert!(review.old_payload.contains("\"one\"") && review.new_payload.contains("\"two\""));
    assert_eq!(review.origin_change, None);

    fixture
        .updates
        .apply(&id(), &review.candidate, at(20))
        .await
        .expect("applied");
    assert_eq!(fixture.version().await, "2.0.0");
    assert_eq!(
        fixture.mode().await,
        Some(SettingValue::Text("fast".to_owned())),
        "a matching key keeps its value"
    );
    assert!(
        fixture.keychain.accounts().is_empty(),
        "the removed secret is deleted"
    );
    assert_eq!(fixture.updates.pending(), Vec::new());

    fixture
        .updates
        .rollback(&id(), "1.0.0", at(30))
        .await
        .expect("rolled back");
    assert_eq!(fixture.version().await, "1.0.0");
    assert_eq!(
        fixture.mode().await,
        Some(SettingValue::Text("fast".to_owned()))
    );
    let error = fixture
        .updates
        .rollback(&id(), "1.0.0", at(31))
        .await
        .expect_err("one slot");
    assert_eq!(
        error.to_string(),
        "up-ext has no earlier version to roll back to"
    );
}

#[tokio::test]
async fn a_skipped_version_is_hidden_until_a_newer_one() {
    let fixture = fixture().await;
    fixture.serve(&[v2()]);
    fixture.state().await;
    let review = fixture.updates.review(&id()).await.expect("the review");
    fixture
        .updates
        .skip(&id(), &review.candidate)
        .await
        .expect("skipped");
    assert_eq!(fixture.updates.pending(), Vec::new());
    assert_eq!(
        fixture.state().await,
        UpdateState::Skipped {
            version: "2.0.0".to_owned()
        }
    );
    fixture.serve(&[with(v2(), "version", "2.1.0".into())]);
    assert_eq!(
        fixture.state().await,
        UpdateState::Offered {
            version: "2.1.0".to_owned()
        }
    );
}

#[tokio::test]
async fn a_failure_in_the_middle_of_apply_keeps_the_old_version() {
    let fixture = fixture().await;
    fixture.serve(&[v2()]);
    fixture.state().await;

    // A second connection makes the settings insert inside the update
    // transaction fail after the package row was already rewritten.
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", fixture.path.display()))
        .await
        .expect("a second connection");
    sqlx::query(
        "CREATE TRIGGER fail_settings BEFORE INSERT ON extension_settings
         BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .execute(&pool)
    .await
    .expect("the trigger");

    let review = fixture.updates.review(&id()).await.expect("the review");
    let error = fixture
        .updates
        .apply(&id(), &review.candidate, at(20))
        .await
        .expect_err("aborted");
    assert!(matches!(error, UpdateError::Package(_)), "{error:?}");
    assert_eq!(
        fixture.version().await,
        "1.0.0",
        "still installed and runnable"
    );
    assert_eq!(
        fixture.mode().await,
        Some(SettingValue::Text("fast".to_owned()))
    );
    assert_eq!(
        fixture.keychain.accounts(),
        ["ext:up-ext:token"],
        "no secret was deleted"
    );
    assert_eq!(fixture.updates.pending().len(), 1, "the offer stays");
}

#[tokio::test]
async fn a_replace_from_another_origin_updates_origin_url() {
    let fixture = fixture().await;
    let prepared = crate::repository::PreparedInstall {
        summary: crate::InstallSummary {
            id: id(),
            name: "Updatable".to_owned(),
            version: "3.0.0".to_owned(),
            author: "other".to_owned(),
            origin_url: "https://other.example/up.json".to_owned(),
            kind: "torrent-provider".to_owned(),
            runtime: "luau".to_owned(),
            hosts: vec!["api.example.org".to_owned()],
            settings: Vec::new(),
        },
        manifest_json: with(v1(), "version", "3.0.0".into()).to_string(),
        repository: None,
        fetched_payload_digest: None,
    };
    let review = fixture
        .updates
        .offer_replace(&prepared)
        .await
        .expect("a review");
    assert_eq!(
        review.origin_change,
        Some((
            fixture.url.clone(),
            "https://other.example/up.json".to_owned()
        ))
    );
    fixture
        .updates
        .apply(&id(), &review.candidate, at(20))
        .await
        .expect("replaced");
    let row = fixture
        .db
        .extensions()
        .get(&id())
        .await
        .expect("row")
        .expect("installed");
    assert_eq!(row.package.origin_url, "https://other.example/up.json");
    assert_eq!(row.package.version, "3.0.0");
    let origins = fixture.repositories.origins().await.expect("origins");
    assert!(
        !origins.contains_key(&id()),
        "no longer tied to the repository"
    );
}

#[test]
fn nested_wildcards_show_widening_and_narrowing() {
    let broad = ["*.example.org".to_owned()];
    let narrow = ["*.api.example.org".to_owned()];
    let widened = host_diff(&narrow, &broad);
    assert_eq!(widened.widened, [(narrow[0].clone(), broad[0].clone())]);
    assert_eq!(widened.added, Vec::<String>::new());
    assert_eq!(widened.removed, Vec::<String>::new());

    let narrowed = host_diff(&broad, &narrow);
    assert_eq!(narrowed.added, Vec::<String>::new());
    assert_eq!(narrowed.widened, Vec::<(String, String)>::new());
    assert_eq!(narrowed.removed, broad);
}

#[test]
fn an_apex_to_wildcard_change_is_not_treated_as_a_widening() {
    let diff = host_diff(&["example.org".to_owned()], &["*.example.org".to_owned()]);
    assert!(
        diff.widened.is_empty(),
        "the guard's wildcard covers subdomains only"
    );
    assert_eq!(diff.added, ["*.example.org"]);
    assert_eq!(diff.removed, ["example.org"]);
}

#[test]
fn a_required_field_with_a_default_is_not_a_new_configuration_need() {
    let new = [required(
        "limit",
        SettingKind::Number {
            min: None,
            max: None,
            integer: false,
            default: Some(5.0),
        },
    )];
    let diff = settings_diff(&[], &new);
    assert!(
        diff.added_required.is_empty(),
        "a valid default already configures the field"
    );
}

#[test]
fn a_small_payload_gets_a_bounded_unified_patch() {
    let diff = payload_diff("return 1\nreturn 2\n", "return 1\nreturn 3\n");
    assert!(!diff.too_large);
    assert_eq!((diff.additions, diff.deletions), (1, 1));
    assert!(diff.patch.contains("+return 3"), "{}", diff.patch);
}

#[test]
fn a_large_payload_gets_a_count_only_fallback() {
    let old = "return 1\n".repeat(9_000);
    let new = "return 2\n".repeat(9_000);
    let diff = payload_diff(&old, &new);
    assert!(diff.too_large);
    assert_eq!(diff.patch, "");
    assert_eq!(diff.additions, 9_000);
}

#[tokio::test]
async fn a_candidate_replaced_by_a_background_check_is_refused() {
    let fixture = fixture().await;
    fixture.serve(&[v2()]);
    fixture.state().await;
    let review = fixture.updates.review(&id()).await.expect("the review");
    fixture.serve(&[with(v2(), "version", "2.1.0".into())]);
    fixture.state().await;

    let error = fixture
        .updates
        .apply(&id(), &review.candidate, at(20))
        .await
        .expect_err("the reviewed version is gone");
    assert!(matches!(error, UpdateError::OfferChanged(_)), "{error:?}");
    assert_eq!(fixture.version().await, "1.0.0");
}

#[tokio::test]
async fn wrong_inline_checksum_is_never_offered() {
    let fixture = fixture().await;
    let luau = v2();
    let mut declarative = luau.clone();
    declarative.as_object_mut().unwrap().remove("payload");
    let declarative = with(
        with(declarative, "runtime", "declarative".into()),
        "declarative",
        json!({
            "request": { "url": "https://example.org/search" },
            "response": { "type": "json", "rows": "$" },
            "fields": { "name": "title", "infohash": "hash" },
        }),
    );
    for entry in [luau, declarative] {
        fixture.serve(&[with(entry, "sha256", "0".repeat(64).into())]);
        let state = fixture.state().await;
        assert!(
            matches!(state, UpdateState::Failed(ref message) if message.contains("payload: sha256 is")),
            "{state:?}"
        );
        assert_eq!(fixture.updates.pending(), []);
    }
}

#[tokio::test]
async fn apply_and_skip_reject_changes_at_the_same_version() {
    let fixture = fixture().await;
    let hashed = with(
        v2(),
        "sha256",
        format!(
            "{:x}",
            sha2::Sha256::digest(
                v2().get("payload")
                    .and_then(Value::as_str)
                    .expect("the source")
            )
        )
        .into(),
    );
    let cases = [
        (
            v2(),
            with(
                v2(),
                "payload",
                v2().get("payload")
                    .and_then(Value::as_str)
                    .expect("the source")
                    .replace("two", "changed")
                    .into(),
            ),
        ),
        (
            hashed.clone(),
            with(
                hashed.clone(),
                "permissions",
                json!({"hosts": ["other.example.org"]}),
            ),
        ),
        (
            hashed.clone(),
            with(
                hashed,
                "settings",
                json!([{"key": "other", "label": "Other", "type": "text"}]),
            ),
        ),
    ];
    for (original, changed) in cases {
        fixture.serve(&[original]);
        fixture.state().await;
        let reviewed = fixture.updates.review(&id()).await.expect("reviewed");
        fixture.serve(&[changed]);
        fixture.state().await;

        assert!(matches!(
            fixture
                .updates
                .apply(&id(), &reviewed.candidate, at(20))
                .await,
            Err(UpdateError::OfferChanged(_))
        ));
        assert!(matches!(
            fixture.updates.skip(&id(), &reviewed.candidate).await,
            Err(UpdateError::OfferChanged(_))
        ));
        assert_eq!(fixture.version().await, "1.0.0");
        assert_eq!(fixture.updates.pending(), [(id(), "2.0.0".to_owned())]);
    }
}

#[tokio::test]
async fn a_hidden_repository_is_not_checked_and_has_no_offer() {
    let fixture = fixture().await;
    fixture
        .db
        .repositories()
        .set_hidden(&fixture.url.clone(), db::Visibility::Hidden)
        .await
        .expect("hidden");
    fixture.serve(&[v2()]);
    let checks = fixture.updates.check(at(10)).await.expect("checked");
    let check = checks
        .into_iter()
        .find(|check| check.id == id())
        .expect("the extension is checked");
    assert_eq!(check.state, UpdateState::OriginHidden);
    assert_eq!(fixture.updates.pending(), Vec::new());
}

#[tokio::test]
async fn removing_a_repository_invalidates_its_pending_offer() {
    let fixture = fixture().await;
    fixture.serve(&[v2()]);
    fixture.state().await;
    assert_eq!(fixture.updates.pending(), [(id(), "2.0.0".to_owned())]);
    fixture
        .updates
        .remove_repository(&format!("{}/", fixture.url))
        .await
        .expect("removed");
    assert_eq!(fixture.updates.pending(), Vec::new());
}

#[tokio::test]
async fn rollback_after_a_cross_origin_replace_restores_the_install_marker() {
    for change in [
        Some(db::Visibility::Shown),
        Some(db::Visibility::Hidden),
        None,
    ] {
        let fixture = fixture().await;
        let prepared = crate::repository::PreparedInstall {
            summary: crate::InstallSummary {
                id: id(),
                name: "Updatable".to_owned(),
                version: "3.0.0".to_owned(),
                author: "other".to_owned(),
                origin_url: "https://other.example/up.json".to_owned(),
                kind: "torrent-provider".to_owned(),
                runtime: "luau".to_owned(),
                hosts: vec!["api.example.org".to_owned()],
                settings: Vec::new(),
            },
            manifest_json: with(v1(), "version", "3.0.0".into()).to_string(),
            repository: None,
            fetched_payload_digest: None,
        };
        let review = fixture
            .updates
            .offer_replace(&prepared)
            .await
            .expect("the replacement review");
        assert!(
            fixture.updates.pending().is_empty(),
            "staged out of the queue"
        );
        fixture
            .updates
            .apply(&id(), &review.candidate, at(20))
            .await
            .expect("replaced");
        let state = match change {
            Some(db::Visibility::Hidden) => {
                fixture
                    .updates
                    .set_repository_visibility(&fixture.url, db::Visibility::Hidden)
                    .await
                    .expect("hidden");
                UpdateState::OriginHidden
            }
            None => {
                fixture
                    .updates
                    .remove_repository(&fixture.url)
                    .await
                    .expect("removed");
                UpdateState::OriginRemoved
            }
            _ => UpdateState::UpToDate,
        };
        fixture
            .updates
            .rollback(&id(), "1.0.0", at(30))
            .await
            .expect("rolled back");
        let installs = fixture.db.repositories().installs().await.expect("markers");
        assert_eq!(installs.get(&id()), Some(&fixture.url));
        assert_eq!(fixture.state().await, state);
    }
}
