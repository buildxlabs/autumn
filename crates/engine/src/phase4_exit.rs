//! The Phase 4 exit criterion (#319), through the engine's repository and
//! manual release-search APIs. Every feed and payload is served on loopback.

use std::{
    collections::HashMap,
    future::{Ready, pending, ready},
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{Router, extract::Query, http::StatusCode, routing::get};
use domain::{AppEvent, ExtensionHealth, ExtensionId, FailureKind};
use extensions::{
    ExtensionError, ExtensionHost, InstallOutcome, InstallSource, ProviderRequest, ProviderSource,
};
use search::{Config, Indexer, NetTransport, SearchOutcome, Searcher};
use serde_json::json;
use settings::AppPaths;
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, runtime::Builder, time::timeout};

use crate::{
    Engine, EngineServices,
    extension_lanes::tests::{engine_with_fixture_extensions, install_searcher},
};

const KEYWORD: &str = "Frieren";
const DUPLICATE_HASH: &str = "f6c3a88af352846e8a2b6cf0b8052b5c6649b121";
const SUBSPLEASE_480_HASH: &str = "89beea99c29a2e59d5938346129dfe7f7c3a923d";
const SUBSPLEASE_720_HASH: &str = "ec738a2ecd0350b850ebaa5eaf712988804e2561";
const PROVIDER_DEADLINE: Duration = Duration::from_secs(3);
const SEARCH_LIMIT: Duration = Duration::from_secs(10);
const SUBSPLEASE: &str = include_str!("phase4_exit/subsplease.luau");
const HANG: &str = include_str!("phase4_exit/broken-hang.luau");
const BROKEN: [(&str, FailureKind); 3] = [
    ("broken-crash", FailureKind::RuntimeError),
    ("broken-loop", FailureKind::CpuLimit),
    ("broken-oom", FailureKind::MemoryLimit),
];

const PACKAGES: [(&str, &str, &str); 5] = [
    ("subsplease", "SubsPlease", SUBSPLEASE),
    (
        "broken-loop",
        "Broken loop",
        include_str!("phase4_exit/broken-loop.luau"),
    ),
    (
        "broken-crash",
        "Broken crash",
        include_str!("phase4_exit/broken-crash.luau"),
    ),
    (
        "broken-oom",
        "Broken OOM",
        include_str!("phase4_exit/broken-oom.luau"),
    ),
    ("broken-hang", "Broken hang", HANG),
];

struct FixtureServer {
    base: String,
    hang_requests: Arc<AtomicUsize>,
}

impl FixtureServer {
    async fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mut entries = Vec::new();
        let nyaa = include_str!("../../search/tests/fixtures/nyaa_rss.xml")
            .replace("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", DUPLICATE_HASH)
            .replace(
                "Sousou no Frieren - 01 (1080p) [ABCD1234].mkv",
                "Sousou no Frieren S2 - 05 (1080p) [6AAEC79A].mkv",
            )
            .replace(
                "Tue, 24 Nov 2026 12:00:00 +0000",
                "Fri, 13 Feb 2026 15:02:16 +0000",
            );
        let hang_requests = Arc::new(AtomicUsize::new(0));
        let hang_count = Arc::clone(&hang_requests);
        let mut app = Router::new()
            .route("/", get(move || ready(nyaa.clone())))
            .route(
                "/json",
                get(|| {
                    ready(include_str!(
                        "../../search/tests/fixtures/animetosho_search.json"
                    ))
                }),
            )
            .route("/api/", get(subsplease_search))
            .route(
                "/hang",
                get(move || {
                    hang_count.fetch_add(1, Ordering::Relaxed);
                    pending::<String>()
                }),
            );
        for (id, name, payload) in PACKAGES {
            let payload = fixture_payload(payload, &base);
            let payload_path = format!("/{id}.luau");
            let entry = json!({
                "id": id, "name": name, "author": "Autumn fixtures",
                "version": "1.0.0", "api_version": 1, "type": "torrent-provider",
                "runtime": "luau", "permissions": { "hosts": ["127.0.0.1"] },
                "payload_url": format!("{base}{payload_path}"),
                "sha256": format!("{:x}", Sha256::digest(payload.as_bytes())),
            });
            let manifest = entry.to_string();
            app = app
                .route(&format!("/{id}.json"), get(move || ready(manifest.clone())))
                .route(&payload_path, get(move || ready(payload.clone())));
            entries.push(entry);
        }
        let index = json!({
            "schema_version": 1, "name": "Phase 4 fixtures", "extensions": entries,
        })
        .to_string();
        app = app.route("/index.json", get(move || ready(index.clone())));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            base,
            hang_requests,
        }
    }
}

fn fixture_payload(payload: &str, base: &str) -> String {
    payload
        .replace("https://subsplease.org", base)
        .replace("http://fixture.test", base)
}

fn subsplease_search(
    Query(query): Query<HashMap<String, String>>,
) -> Ready<Result<&'static str, StatusCode>> {
    ready(
        if query.get("f").is_some_and(|f| f == "search")
            && query.get("tz").is_some_and(|tz| tz == "UTC")
            && query.get("s").is_some_and(|keyword| keyword == KEYWORD)
        {
            Ok(include_str!("phase4_exit/subsplease_search.json"))
        } else {
            Err(StatusCode::BAD_REQUEST)
        },
    )
}

#[test]
fn installed_providers_share_search_with_built_ins_and_fail_independently() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(FixtureServer::start());
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(
        dir.path().join("config"),
        dir.path().join("data"),
        dir.path().join("cache"),
    );
    paths.create_dirs().unwrap();
    let (events, receiver) = flume::unbounded();
    let http = net::GuardedClient::builder()
        .allow_loopback()
        .build()
        .unwrap();
    let mut engine = engine_with_fixture_extensions(&runtime, &paths, http, events);
    let lanes = Arc::get_mut(&mut engine.extensions).unwrap();
    // The loop trips the production 1 s CPU cap well before the 3 s search
    // deadline. A shorter cap could also kill the OOM fixture while it
    // allocates on a loaded machine, recording CpuLimit instead of
    // MemoryLimit. The hanging request reaches the search deadline well
    // before the VM's wall cap.
    lanes.set_test_time_limits(Duration::from_secs(1), Duration::from_secs(12));
    let config = Config::default()
        .with_nyaa_base_url(&server.base)
        .with_animetosho_base_url(&server.base);
    let providers = Arc::clone(&engine.extensions);
    let searcher = Searcher::new(NetTransport::new(net::Client::new().unwrap(), config))
        .with_providers(providers)
        .with_provider_deadline(PROVIDER_DEADLINE);
    install_searcher(&engine, searcher);

    runtime.block_on(async {
        install_repository(&engine, &format!("{}/index.json", server.base)).await;
        for search in 1..=4 {
            let outcome = timeout(
                SEARCH_LIMIT,
                engine.search_releases(KEYWORD.to_owned(), true),
            )
            .await
            .expect("the release search must finish before the VM wall limit")
            .expect("the healthy lanes must answer");
            assert_failures(&outcome, search);
            assert_results(&outcome);
            assert_eq!(server.hang_requests.load(Ordering::Relaxed), search);
            assert_health(&engine, search).await;
            assert_events(&receiver, search);
        }
    });
}

fn assert_events(receiver: &flume::Receiver<AppEvent>, search: usize) {
    let mut auto_disabled: Vec<_> = receiver
        .drain()
        .filter_map(|event| match event {
            AppEvent::ExtensionAutoDisabled { id, failure } => Some((id, failure.kind)),
            AppEvent::ExtensionHealthChanged { id, .. } => {
                assert_ne!(
                    id.as_str(),
                    "broken-hang",
                    "deadline cancellation changes no health"
                );
                None
            }
            _ => None,
        })
        .collect();
    auto_disabled.sort_by(|(left, _), (right, _)| left.as_str().cmp(right.as_str()));
    if search == 3 {
        assert_eq!(
            auto_disabled,
            [
                (ExtensionId::new("broken-loop"), FailureKind::CpuLimit),
                (ExtensionId::new("broken-oom"), FailureKind::MemoryLimit),
            ]
        );
    } else {
        assert!(
            auto_disabled.is_empty(),
            "unexpected events on search {search}: {auto_disabled:?}"
        );
    }
}

async fn install_repository(engine: &Engine, repository: &str) {
    let added = engine.add_repository(repository.to_owned()).await.unwrap();
    assert_eq!((added.entries, added.error), (PACKAGES.len(), None));
    for (id, _, _) in PACKAGES {
        let outcome = engine
            .prepare_extension_install(InstallSource::Entry {
                repository: repository.to_owned(),
                id: id.to_owned(),
            })
            .await
            .unwrap();
        let prepared = match outcome {
            InstallOutcome::Ready(prepared) => Some(prepared),
            _ => None,
        }
        .expect("the fixture package is ready");
        assert_eq!(prepared.summary.origin_url, repository);
        engine.install_extension(prepared).await.unwrap();
    }
}

fn assert_results(outcome: &SearchOutcome) {
    let duplicates: Vec<_> = outcome
        .torrents
        .iter()
        .filter(|row| row.infohash == DUPLICATE_HASH)
        .collect();
    assert!(
        matches!(&duplicates[..], [row] if row.indexer == Indexer::Nyaa && row.trusted),
        "{duplicates:?}"
    );
    assert!(
        outcome
            .torrents
            .iter()
            .any(|row| row.indexer == Indexer::AnimeTosho),
        "the AnimeTosho feed answers too"
    );

    let mut extension_rows: Vec<_> = outcome
        .torrents
        .iter()
        .filter(|row| matches!(row.indexer, Indexer::Extension { .. }))
        .collect();
    extension_rows.sort_by(|left, right| left.infohash.cmp(&right.infohash));
    let actual: Vec<_> = extension_rows
        .iter()
        .map(|row| (row.infohash.as_str(), row.name.as_str()))
        .collect();
    assert_eq!(
        actual,
        [
            (
                SUBSPLEASE_480_HASH,
                "[SubsPlease] Sousou no Frieren S2 - 05 (480p)"
            ),
            (
                SUBSPLEASE_720_HASH,
                "[SubsPlease] Sousou no Frieren S2 - 05 (720p)"
            ),
        ]
    );
    for row in extension_rows {
        assert!(matches!(&row.indexer, Indexer::Extension { id, name }
            if id.as_str() == "subsplease" && name.as_ref() == "SubsPlease"));
        assert_eq!(
            (row.seeders, row.size, row.published),
            (None, None, Some(1_770_994_936))
        );
        assert!(row.magnet_url.is_some());
    }
}

fn assert_failures(outcome: &SearchOutcome, search: usize) {
    let expected = if search <= 3 {
        ["broken-crash", "broken-hang", "broken-loop", "broken-oom"].as_slice()
    } else {
        ["broken-crash", "broken-hang"].as_slice()
    };
    let actual: Vec<_> = outcome
        .failures
        .iter()
        .filter_map(|failure| match (&failure.indexer, &failure.error) {
            (Indexer::Extension { id, .. }, search::Error::ProviderTimeout { id: source })
                if id.as_str() == "broken-hang" && id == source =>
            {
                Some(id.as_str())
            }
            (Indexer::Extension { id, .. }, search::Error::Provider { id: source, .. })
                if id.as_str() != "broken-hang" && id == source =>
            {
                Some(id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(actual, expected, "{:?}", outcome.failures);
    assert_eq!(
        outcome.failures.len(),
        expected.len(),
        "{:?}",
        outcome.failures
    );
}

async fn assert_health(engine: &Engine, search: usize) {
    let installed = engine.installed_extensions().await.unwrap();
    for (id, kind) in BROKEN {
        let id = ExtensionId::new(id);
        let summary = installed.iter().find(|row| row.id == id).unwrap();
        let stored = engine.db.extensions().get(&id).await.unwrap().unwrap();
        let disabled = kind.strikes() && search >= 3;
        assert_eq!(stored.auto_disabled, disabled, "{id} on search {search}");
        let failure = match &summary.health {
            ExtensionHealth::Failing(failure) if !disabled => Some(failure),
            ExtensionHealth::AutoDisabled(Some(failure)) if disabled => Some(failure),
            _ => None,
        }
        .expect("health agrees with the database");
        assert_eq!(failure.kind, kind);
        let last_error = stored.last_error.expect("failure is persisted");
        if kind == FailureKind::RuntimeError {
            assert!(
                last_error.contains("the fixture site changed"),
                "{last_error}"
            );
            assert!(summary.traceback.is_some());
        }
    }
    let hang = ExtensionId::new("broken-hang");
    let stored = engine.db.extensions().get(&hang).await.unwrap().unwrap();
    assert!(!stored.auto_disabled);
    assert_eq!(stored.last_error, None);
    assert_eq!(
        installed.iter().find(|row| row.id == hang).unwrap().health,
        ExtensionHealth::Healthy
    );
}

#[tokio::test]
async fn extension_http_blocks_the_same_loopback_request_without_the_override() {
    let server = FixtureServer::start().await;
    let id = ExtensionId::new("subsplease");
    let host = ExtensionHost::start(
        vec![ProviderSource {
            id: id.clone(),
            name: "SubsPlease".to_owned(),
            version: "1.0.0".to_owned(),
            source: fixture_payload(SUBSPLEASE, &server.base).into(),
            hosts: vec![net::DeclaredHost::parse("127.0.0.1").unwrap()],
        }],
        &net::GuardedClient::new().unwrap(),
    );
    let result = host.search(&id, ProviderRequest::keyword(KEYWORD)).await;
    assert!(
        matches!(&result, Err(ExtensionError::NetworkBlocked(message)) if message.contains("loopback")),
        "{result:?}"
    );
}
