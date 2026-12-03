use std::{
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::UNIX_EPOCH,
};

use axum::{Router, extract::State, http::StatusCode, response::IntoResponse, routing::get};
use serde_json::json;
use tokio::net::TcpListener;

use super::*;

const GOOD_LUAU: &str = r#"return { search = function() return { { name = "hit" } } end }"#;

#[test]
fn urls_normalize_for_dedupe() {
    let normalize = |url: &str| normalize_url(url, Scheme::HttpsOnly).map(String::from);
    for same in [
        "https://Example.ORG/index.json",
        "HTTPS://example.org:443/index.json/",
        "https://example.org/index.json#top",
    ] {
        assert_eq!(
            normalize(same),
            Ok("https://example.org/index.json".to_owned()),
            "{same}"
        );
    }
    assert_eq!(
        normalize("http://example.org/i.json"),
        Err(RepositoryError::NotHttps(
            "http://example.org/i.json".to_owned()
        ))
    );
    assert!(matches!(
        normalize("https://me:pw@example.org/i.json"),
        Err(RepositoryError::InvalidUrl { .. })
    ));
}

#[test]
fn the_envelope_is_checked_and_unknown_fields_ignored() {
    let index = parse_index(r#"{"schema_version":1,"name":"R","extra":true,"extensions":[]}"#)
        .expect("parses");
    assert_eq!(index.name, "R");
    assert_eq!(
        parse_index(r#"{"schema_version":2,"name":"R","extensions":[]}"#),
        Err(RepositoryError::UnsupportedSchema("2".to_owned()))
    );
    assert_eq!(
        parse_index(r#"{"schema_version":1,"extensions":[]}"#).map_err(|error| error.to_string()),
        Err("the repository index is invalid: name: expected a non-empty string".to_owned())
    );
    assert!(matches!(
        parse_index("[]"),
        Err(RepositoryError::BadIndex(_))
    ));
}

fn manifest(id: &str, version: &str) -> Value {
    json!({
        "id": id, "name": format!("{id} name"), "author": "someone", "version": version,
        "api_version": 1, "type": "torrent-provider", "runtime": "luau",
        "permissions": { "hosts": ["example.org"] },
        "payload": GOOD_LUAU,
    })
}

fn with(mut entry: Value, key: &str, value: Value) -> Value {
    if let Value::Object(object) = &mut entry {
        object.insert(key.to_owned(), value);
    }
    entry
}

fn without(mut entry: Value, key: &str) -> Value {
    if let Value::Object(object) = &mut entry {
        object.remove(key);
    }
    entry
}

#[test]
fn entries_are_flagged_invalid_or_incompatible() {
    let base = with(
        without(manifest("good-ext", "1.0.0"), "payload"),
        "payload_url",
        "https://example.org/p.luau".into(),
    );
    assert!(check_entry(&base).is_ok(), "a payload_url-only entry lists");
    let check = |key: &str, value: Value| check_entry(&with(base.clone(), key, value));
    assert!(matches!(
        check("id", "Bad Id".into()),
        Err(EntryProblem::Invalid(_))
    ));
    assert!(matches!(
        check("api_version", 9.into()),
        Err(EntryProblem::Incompatible(_))
    ));
    assert!(matches!(
        check("type", "manga-source".into()),
        Err(EntryProblem::Incompatible(_))
    ));
    assert!(matches!(
        check("min_app_version", "99.0.0".into()),
        Err(EntryProblem::Incompatible(_))
    ));
}

/// What the fixture server answers; tests change it as they go.
#[derive(Clone, Default)]
struct Served {
    index: Arc<Mutex<(StatusCode, String)>>,
    payload: Arc<Mutex<String>>,
    manifest: Arc<Mutex<String>>,
    provider_requests: Arc<Mutex<usize>>,
}

impl Served {
    fn index(&self, status: StatusCode, body: String) {
        *self.index.lock().expect("lock") = (status, body);
    }
}

async fn serve(served: Served) -> String {
    let app = Router::new()
        .route(
            "/index.json",
            get(|State(served): State<Served>| async move {
                served.index.lock().expect("lock").clone().into_response()
            }),
        )
        .route(
            "/big.json",
            get(|| async { "x".repeat(usize::try_from(MAX_INDEX_BYTES).unwrap_or(0) + 1) }),
        )
        .route(
            "/p.luau",
            get(|State(served): State<Served>| async move {
                served.payload.lock().expect("lock").clone()
            }),
        )
        .route(
            "/provider",
            get(|State(served): State<Served>| async move {
                *served.provider_requests.lock().expect("lock") += 1;
                "provider response"
            }),
        )
        .route(
            "/m.json",
            get(|State(served): State<Served>| async move {
                served.manifest.lock().expect("lock").clone()
            }),
        )
        .with_state(served);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("a port");
    let port = listener.local_addr().expect("an address").port();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("the server") });
    format!("http://repo.test:{port}")
}

fn index(entries: &[Value]) -> String {
    json!({ "schema_version": 1, "name": "Fixture repo", "extensions": entries }).to_string()
}

struct Fixture {
    _dir: tempfile::TempDir,
    db: Db,
    repositories: Repositories,
    served: Served,
    base: String,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("a temp directory");
    let db = Db::open(&dir.path().join("autumn.db"))
        .await
        .expect("the database");
    let http = GuardedClient::builder()
        .allow_loopback()
        .static_dns([("repo.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])])
        .build()
        .expect("the client");
    let served = Served::default();
    served.index(StatusCode::OK, index(&[]));
    let base = serve(served.clone()).await;
    Fixture {
        repositories: Repositories::new(db.clone(), http).allow_http(),
        _dir: dir,
        db,
        served,
        base,
    }
}

/// The prepared package of a `Ready` outcome.
fn ready(outcome: Result<InstallOutcome, RepositoryError>) -> PreparedInstall {
    match outcome {
        Ok(InstallOutcome::Ready(prepared)) => Some(prepared),
        _ => None,
    }
    .expect("nothing is installed yet, so it is ready")
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

impl Fixture {
    fn url(&self) -> String {
        format!("{}/index.json", self.base)
    }

    async fn add(&self) -> RepositorySummary {
        self.repositories
            .add(&self.url(), at(100))
            .await
            .expect("added")
    }

    async fn rows(&self) -> usize {
        Packages::new(&self.db)
            .installed()
            .await
            .expect("installed")
            .len()
    }

    async fn install_entry(&self, id: &str) -> Result<InstallOutcome, RepositoryError> {
        self.repositories
            .prepare(InstallSource::Entry {
                repository: self.url(),
                id: id.to_owned(),
            })
            .await
    }
}

#[tokio::test]
async fn an_index_lists_its_entries_with_one_invalid_entry_isolated() {
    let fixture = fixture().await;
    fixture.served.index(
        StatusCode::OK,
        index(&[manifest("good-ext", "1.0.0"), json!({ "id": "Bad Id" })]),
    );
    let added = fixture.add().await;
    assert_eq!(
        (added.name.as_deref(), added.entries, added.error),
        (Some("Fixture repo"), 2, None)
    );

    let entries = fixture
        .repositories
        .marketplace(at(101))
        .await
        .expect("listed");
    let states: Vec<_> = entries
        .iter()
        .map(|entry| (entry.id.as_deref(), &entry.state))
        .collect();
    assert!(
        matches!(
            states.as_slice(),
            [
                (Some("good-ext"), EntryState::Installable),
                (
                    Some("Bad Id"),
                    EntryState::Unavailable(EntryProblem::Invalid(_))
                )
            ]
        ),
        "{states:?}"
    );
}

#[tokio::test]
async fn normalized_urls_are_deduplicated() {
    let fixture = fixture().await;
    fixture.add().await;
    let again = format!(
        "{}/",
        fixture
            .url()
            .replace("http://repo.test", "HTTP://REPO.TEST")
    );
    let error = fixture
        .repositories
        .add(&again, at(1))
        .await
        .expect_err("a duplicate");
    assert_eq!(error, RepositoryError::Duplicate(fixture.url()));
}

#[tokio::test]
async fn an_oversized_index_is_a_recorded_error() {
    let fixture = fixture().await;
    let added = fixture
        .repositories
        .add(&format!("{}/big.json", fixture.base), at(1))
        .await
        .expect("added despite the failed fetch");
    assert_eq!(added.entries, 0);
    let error = added.error.expect("the fetch failed");
    assert!(error.starts_with("could not fetch"), "{error}");
}

#[tokio::test]
async fn a_failed_refresh_keeps_the_cached_entries_marked_stale() {
    let fixture = fixture().await;
    fixture
        .served
        .index(StatusCode::OK, index(&[manifest("good-ext", "1.0.0")]));
    fixture.add().await;

    fixture
        .served
        .index(StatusCode::INTERNAL_SERVER_ERROR, "down".to_owned());
    let refreshed = fixture
        .repositories
        .refresh(&fixture.url(), at(200))
        .await
        .expect("refreshed");
    assert_eq!(refreshed.entries, 1, "the cached index is kept");
    assert_eq!(refreshed.refreshed_at, Some(at(100)));
    let reason = refreshed.error.expect("the failure is recorded");
    assert!(reason.ends_with("HTTP 500"), "{reason}");
    let entries = fixture
        .repositories
        .marketplace(at(200) + INDEX_TTL - Duration::from_secs(1))
        .await
        .expect("listed");
    assert!(
        entries
            .iter()
            .all(|entry| entry.stale.as_deref() == Some(reason.as_str())),
        "{entries:?}"
    );

    fixture
        .served
        .index(StatusCode::OK, index(&[manifest("good-ext", "1.0.0")]));
    let entries = fixture
        .repositories
        .marketplace(at(200) + INDEX_TTL)
        .await
        .expect("listed");
    assert!(
        entries.iter().all(|entry| entry.stale.is_none()),
        "an expired index is fetched again: {entries:?}"
    );
}

#[tokio::test]
async fn an_entry_installs_with_its_payload_fetched_and_checked() {
    let fixture = fixture().await;
    *fixture.served.payload.lock().expect("lock") = GOOD_LUAU.to_owned();
    let entry = with(
        with(
            without(manifest("good-ext", "1.0.0"), "payload"),
            "payload_url",
            format!("{}/p.luau", fixture.base).into(),
        ),
        "sha256",
        hex(&Sha256::digest(GOOD_LUAU.as_bytes())).into(),
    );
    fixture.served.index(StatusCode::OK, index(&[entry]));
    fixture.add().await;

    let prepared = ready(fixture.install_entry("good-ext").await);
    assert_eq!(prepared.summary.origin_url, fixture.url());
    assert_eq!(prepared.summary.hosts, ["example.org"]);
    assert_eq!(fixture.rows().await, 0, "nothing is written before commit");
    fixture
        .repositories
        .commit(&prepared, at(2))
        .await
        .expect("installed");
    let installed = Packages::new(&fixture.db).installed().await.expect("rows");
    assert_eq!(
        installed
            .iter()
            .map(|package| (package.manifest.id.as_str(), package.origin_url.as_str()))
            .collect::<Vec<_>>(),
        [("good-ext", fixture.url().as_str())]
    );
    assert_eq!(
        fixture.install_entry("good-ext").await,
        Err(RepositoryError::AlreadyInstalled(ExtensionId::new(
            "good-ext"
        )))
    );

    *fixture.served.manifest.lock().expect("lock") = manifest("good-ext", "2.0.0").to_string();
    let outcome = fixture
        .repositories
        .prepare(InstallSource::ManifestUrl(format!(
            "{}/m.json",
            fixture.base
        )))
        .await
        .expect("prepared");
    assert!(
        matches!(&outcome, InstallOutcome::NeedsReplace { installed_origin, .. } if *installed_origin == fixture.url()),
        "the same id from another origin asks for a replace: {outcome:?}"
    );
}

#[tokio::test]
async fn bad_packages_are_refused_and_leave_no_row() {
    let fixture = fixture().await;
    *fixture.served.payload.lock().expect("lock") = GOOD_LUAU.to_owned();
    let fetched = with(
        without(manifest("hash-ext", "1.0.0"), "payload"),
        "payload_url",
        format!("{}/p.luau", fixture.base).into(),
    );
    let inline_definition = with(
        with(
            without(manifest("hashed-decl", "1.0.0"), "payload"),
            "runtime",
            "declarative".into(),
        ),
        "declarative",
        json!({ "request": { "url": "https://example.org/search" } }),
    );
    fixture.served.index(
        StatusCode::OK,
        index(&[
            with(inline_definition, "sha256", "0".repeat(64).into()),
            with(fetched, "sha256", "0".repeat(64).into()),
            with(
                manifest("inline-ext", "1.0.0"),
                "sha256",
                "0".repeat(64).into(),
            ),
            with(
                manifest("broken-ext", "1.0.0"),
                "payload",
                "return {}".into(),
            ),
            with(
                manifest("raise-ext", "1.0.0"),
                "payload",
                "error('boom')".into(),
            ),
            with(
                with(
                    without(manifest("decl-ext", "1.0.0"), "payload"),
                    "runtime",
                    "declarative".into(),
                ),
                "declarative",
                json!({ "request": { "url": "https://example.org/?q={{ nope }}" } }),
            ),
        ]),
    );
    fixture.add().await;

    for id in ["hash-ext", "inline-ext", "hashed-decl"] {
        let error = fixture.install_entry(id).await.expect_err("mismatch");
        assert!(
            matches!(error, RepositoryError::Sha256Mismatch { .. }),
            "{error}"
        );
    }
    let error = fixture
        .install_entry("broken-ext")
        .await
        .expect_err("no search");
    assert!(
        matches!(
            error,
            RepositoryError::LoadFailed(ExtensionError::InvalidProvider(_))
        ),
        "{error}"
    );
    let error = fixture
        .install_entry("raise-ext")
        .await
        .expect_err("raises");
    assert!(
        error
            .to_string()
            .starts_with("the provider failed to load: "),
        "{error}"
    );
    let error = fixture
        .install_entry("decl-ext")
        .await
        .expect_err("a broken definition");
    assert!(
        matches!(
            error,
            RepositoryError::LoadFailed(ExtensionError::InvalidProvider(_))
                | RepositoryError::Manifest(_)
        ),
        "{error}"
    );
    assert_eq!(fixture.rows().await, 0);

    let strict = Repositories::new(fixture.db.clone(), GuardedClient::new().expect("client"));
    let error = strict
        .prepare(InstallSource::ManifestUrl(format!(
            "{}/m.json",
            fixture.base
        )))
        .await
        .expect_err("http is refused");
    assert!(matches!(error, RepositoryError::NotHttps(_)), "{error}");
}

#[tokio::test]
async fn removing_a_repository_orphans_its_installs() {
    let fixture = fixture().await;
    fixture
        .served
        .index(StatusCode::OK, index(&[manifest("good-ext", "1.0.0")]));
    fixture.add().await;
    let prepared = ready(fixture.install_entry("good-ext").await);
    fixture
        .repositories
        .commit(&prepared, at(2))
        .await
        .expect("installed");

    let entries = fixture
        .repositories
        .marketplace(at(3))
        .await
        .expect("listed");
    let states: Vec<_> = entries.iter().map(|entry| entry.state.clone()).collect();
    assert_eq!(
        states,
        [EntryState::Installed {
            version: "1.0.0".to_owned()
        }]
    );

    fixture
        .repositories
        .remove(&fixture.url())
        .await
        .expect("removed");
    assert_eq!(fixture.repositories.list().await.expect("list"), Vec::new());
    let id = ExtensionId::new("good-ext");
    assert_eq!(
        fixture
            .repositories
            .origins()
            .await
            .expect("origins")
            .get(&id),
        Some(&Origin::RepositoryRemoved(fixture.url()))
    );
    assert_eq!(
        Packages::new(&fixture.db)
            .runnable()
            .await
            .expect("runnable")
            .len(),
        1,
        "still installed and runnable"
    );

    fixture.add().await;
    assert_eq!(
        fixture
            .repositories
            .origins()
            .await
            .expect("origins")
            .get(&id),
        Some(&Origin::Current),
        "re-adding the URL restores it"
    );
}

#[tokio::test]
async fn preparing_an_install_does_not_contact_the_providers_hosts() {
    let fixture = fixture().await;
    let entry = with(
        with(
            manifest("network-ext", "1.0.0"),
            "permissions",
            json!({"hosts": ["repo.test"]}),
        ),
        "payload",
        format!(
            r#"
            pcall(function() autumn.http.fetch({{url = "{}/provider"}}) end)
            {GOOD_LUAU}
            "#,
            fixture.base,
        )
        .into(),
    );
    fixture.served.index(StatusCode::OK, index(&[entry]));
    fixture.add().await;

    let prepared = ready(fixture.install_entry("network-ext").await);
    assert_eq!(prepared.summary.hosts, ["repo.test"]);
    assert_eq!(*fixture.served.provider_requests.lock().unwrap(), 0);
}

#[derive(Clone, Default)]
struct LogOutput(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogOutput {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn repository_logs_keep_remote_hosts_urls_and_errors_private() {
    use tracing::instrument::WithSubscriber as _;

    let fixture = fixture().await;
    fixture.served.index(
        StatusCode::OK,
        json!({"schema_version": "private-schema-value"}).to_string(),
    );
    let output = LogOutput::default();
    let writer = output.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("extensions::repository=debug,net::guarded=debug")
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let refresh = fixture
        .repositories
        .add(
            &format!("{}/index.json?token=private-query-value", fixture.base),
            at(100),
        )
        .with_subscriber(subscriber)
        .await
        .expect("failed refresh is recorded");

    assert!(refresh.error.unwrap().contains("private-schema-value"));
    let log = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("extension request") && log.contains("the repository refresh failed"),
        "{log}"
    );
    for private in ["repo.test", "private-query-value", "private-schema-value"] {
        assert!(!log.contains(private), "{log}");
    }
}
