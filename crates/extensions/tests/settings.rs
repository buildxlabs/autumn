//! `autumn.settings.get` through a real VM, with settings in a temp
//! `autumn.db` and secrets in a memory keychain (#307).

#![expect(clippy::unwrap_used, reason = "test setup panics when it fails")]

use std::{
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
};

use axum::{Router, routing::get};
use db::Db;
use domain::ExtensionId;
use extensions::{
    ExtensionHost, ExtensionSettings, MemoryKeychain, Packages, ProviderRequest, ProviderSource,
    SettingChange, SettingValue, SettingsSource,
};
use net::{DeclaredHost, GuardedClient};
use serde_json::json;
use tokio::{net::TcpListener, sync::Notify};

const ID: &str = "conf-ext";

fn manifest() -> String {
    json!({
        "id": ID,
        "name": "Configured",
        "author": "someone",
        "version": "1.0.0",
        "api_version": 1,
        "type": "torrent-provider",
        "runtime": "luau",
        "permissions": { "hosts": ["api.test"] },
        "payload": "return {}",
        "settings": [
            { "key": "mode", "label": "Mode", "type": "select", "default": "a",
              "options": [{ "value": "a", "label": "A" }, { "value": "b", "label": "B" }] },
            { "key": "limit", "label": "Limit", "type": "number", "default": 3 },
            { "key": "adult", "label": "Adult", "type": "toggle" },
            { "key": "token", "label": "Token", "type": "secret" },
        ],
    })
    .to_string()
}

struct Fixture {
    _dir: tempfile::TempDir,
    settings: ExtensionSettings,
    host: ExtensionHost,
}

async fn fixture(lua: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("autumn.db")).await.unwrap();
    Packages::new(&db)
        .install(&manifest(), "https://example.org/i.json", UNIX_EPOCH)
        .await
        .unwrap();
    let settings = ExtensionSettings::new(db, Arc::new(MemoryKeychain::default()));
    let source = ProviderSource {
        id: ExtensionId::new(ID),
        name: "Configured".to_owned(),
        version: "1.0.0".to_owned(),
        source: lua.to_owned().into(),
        hosts: vec![DeclaredHost::parse("api.test").unwrap()],
    };
    let loopback = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let client = GuardedClient::builder()
        .allow_loopback()
        .static_dns([("api.test", loopback)])
        .build()
        .unwrap();
    let shared: Arc<dyn SettingsSource> = Arc::new(settings.clone());
    let host = ExtensionHost::start_with_settings(vec![source], &client, &shared);
    Fixture {
        _dir: dir,
        settings,
        host,
    }
}

async fn name(fixture: &Fixture, keyword: &str) -> String {
    let rows = fixture
        .host
        .search(&ExtensionId::new(ID), ProviderRequest::keyword(keyword))
        .await
        .unwrap();
    rows.into_iter().next().and_then(|row| row.name).unwrap()
}

async fn save(fixture: &Fixture, key: &str, value: SettingValue) {
    fixture
        .settings
        .save(
            &ExtensionId::new(ID),
            vec![(key.to_owned(), SettingChange::Set(value))],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn get_returns_typed_values_defaults_and_nil() {
    let fixture = fixture(
        r#"return { search = function()
            local s = autumn.settings
            local ok, err = pcall(s.get, "undeclared")
            return { { name = table.concat({
                tostring(s.get("mode")), typeof(s.get("limit")), tostring(s.get("limit")),
                tostring(s.get("adult")), tostring(s.get("token")), err,
            }, "|") } }
        end }"#,
    )
    .await;
    assert_eq!(
        name(&fixture, "x").await,
        "a|number|3|nil|nil|autumn.settings.get: invalid_argument: no setting named \"undeclared\" is declared in the manifest"
    );

    save(&fixture, "mode", SettingValue::Text("b".to_owned())).await;
    save(&fixture, "adult", SettingValue::Bool(true)).await;
    save(&fixture, "token", SettingValue::Text("hunter22".to_owned())).await;
    let next = name(&fixture, "x").await;
    assert!(next.starts_with("b|number|3|true|hunter22|"), "{next}");
}

/// A `/wait` route that reports arrival and answers only once released.
async fn serve(arrived: Arc<Notify>, release: Arc<Notify>) -> String {
    let app = Router::new().route(
        "/wait",
        get(move || {
            let (arrived, release) = (Arc::clone(&arrived), Arc::clone(&release));
            async move {
                arrived.notify_one();
                release.notified().await;
                "ok"
            }
        }),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://api.test:{port}/wait")
}

#[tokio::test]
async fn a_save_during_a_call_changes_only_the_next_call() {
    let fixture = Arc::new(
        fixture(
            r#"return { search = function(request)
                local before = autumn.settings.get("mode")
                if request.keyword ~= "" then autumn.http.fetch({ url = request.keyword }) end
                return { { name = before .. "/" .. autumn.settings.get("mode") } }
            end }"#,
        )
        .await,
    );
    let (arrived, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let url = serve(Arc::clone(&arrived), Arc::clone(&release)).await;

    let call = tokio::spawn({
        let fixture = Arc::clone(&fixture);
        async move { name(&fixture, &url).await }
    });
    tokio::time::timeout(Duration::from_secs(10), arrived.notified())
        .await
        .unwrap();
    save(&fixture, "mode", SettingValue::Text("b".to_owned())).await;
    release.notify_one();

    assert_eq!(call.await.unwrap(), "a/a", "the call kept its snapshot");
    assert_eq!(
        name(&fixture, "").await,
        "b/b",
        "the next call sees the save"
    );
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_logged_secret_is_redacted() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let _default = tracing::subscriber::set_default(subscriber);

    let fixture = fixture(
        r#"return { search = function()
            autumn.log.info("token is " .. autumn.settings.get("token"))
            return { { name = "done" } }
        end }"#,
    )
    .await;
    save(&fixture, "token", SettingValue::Text("hunter22".to_owned())).await;
    assert_eq!(name(&fixture, "x").await, "done");

    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("token is <redacted>"), "{text}");
    assert!(!text.contains("hunter22"), "{text}");
}

#[tokio::test]
async fn a_declarative_source_sends_its_required_secret_without_logging_it() {
    const SECRET: &str = "sk-declarative-777";
    let received = Arc::new(Mutex::new(Vec::<String>::new()));
    let port = serve_feed(Arc::clone(&received)).await;

    let manifest = json!({
        "id": "decl-ext",
        "name": "Declarative",
        "author": "someone",
        "version": "1.0.0",
        "api_version": 1,
        "type": "torrent-provider",
        "runtime": "declarative",
        "permissions": { "hosts": ["api.test"] },
        "settings": [
            { "key": "api_key", "label": "API key", "type": "secret", "required": true },
        ],
        "declarative": {
            "request": {
                "url": format!("http://api.test:{port}/feed"),
                "headers": { "X-Api-Key": "{{ settings.api_key }}" },
            },
            "response": { "type": "json", "rows": "$" },
            "fields": { "name": "title", "infohash": "hash" },
        },
    })
    .to_string();
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("autumn.db")).await.unwrap();
    Packages::new(&db)
        .install(&manifest, "https://example.org/i.json", UNIX_EPOCH)
        .await
        .unwrap();
    let id = ExtensionId::new("decl-ext");
    let settings = ExtensionSettings::new(db.clone(), Arc::new(MemoryKeychain::default()));
    assert!(
        settings.needs_configuration(&id).await.unwrap(),
        "a declarative source with an unset required secret needs configuration"
    );
    settings
        .save(
            &id,
            vec![(
                "api_key".to_owned(),
                SettingChange::Set(SettingValue::Text(SECRET.to_owned())),
            )],
        )
        .await
        .unwrap();
    assert!(!settings.needs_configuration(&id).await.unwrap());

    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _default = tracing::subscriber::set_default(subscriber);

    let sources = Packages::new(&db).runnable().await.unwrap();
    let loopback = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let client = GuardedClient::builder()
        .allow_loopback()
        .static_dns([("api.test", loopback)])
        .build()
        .unwrap();
    let shared: Arc<dyn SettingsSource> = Arc::new(settings);
    let host = ExtensionHost::start_with_settings(sources, &client, &shared);
    let rows = host
        .search(&id, ProviderRequest::keyword("frieren"))
        .await
        .unwrap();
    assert_eq!(
        rows.first().and_then(|row| row.name.as_deref()),
        Some("[Decl] Frieren - 05")
    );
    assert_eq!(
        *received.lock().unwrap(),
        [SECRET],
        "the site got the secret"
    );

    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("api.test"), "the request is logged: {log}");
    assert!(
        !log.contains(SECRET),
        "the secret never reaches a log line: {log}"
    );
}

/// Serves `/feed`, recording each request's `X-Api-Key`; returns the port.
async fn serve_feed(received: Arc<Mutex<Vec<String>>>) -> u16 {
    let app = Router::new().route(
        "/feed",
        get(move |headers: axum::http::HeaderMap| {
            let seen = Arc::clone(&received);
            async move {
                let key = headers
                    .get("x-api-key")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                seen.lock().unwrap().push(key);
                r#"[{"title": "[Decl] Frieren - 05", "hash": "0123456789abcdef0123456789abcdef01234567"}]"#
            }
        }),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}
