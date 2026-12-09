//! The `tracing` setup: daily log files under `<data>/logs/` plus stderr
//! (ARCHITECTURE §7). Debug builds also record ERROR events in the local
//! diagnostics directory; nothing in here sends logs off the machine.

use std::{fs, path::Path};

use anyhow::Context as _;
use tracing::{Event, Level, Metadata, Subscriber, level_filters::LevelFilter};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_log::NormalizeEvent as _;
use tracing_subscriber::{
    EnvFilter, Layer as _,
    filter::FilterExt as _,
    layer::{Context as LayerContext, Filter, SubscriberExt as _},
    util::SubscriberInitExt as _,
};

/// Log files are `autumn.YYYY-MM-DD.log` (UTC).
const FILE_PREFIX: &str = "autumn";
const FILE_SUFFIX: &str = "log";
/// One week of daily files; older ones are deleted on rotation (decision #17).
const MAX_LOG_FILES: usize = 7;

/// Installs the global subscriber, and routes `log` records (GPUI logs
/// through `log`) into it.
///
/// `RUST_LOG`, when set, is the filter for both the file and stderr.
/// Otherwise the file gets INFO and stderr gets WARN. HTTP transport
/// diagnostics below INFO are excluded from disk regardless of `RUST_LOG`.
pub(crate) fn init(log_dir: &Path, data_dir: &Path) -> anyhow::Result<()> {
    let rust_log = std::env::var("RUST_LOG").ok();
    let subscriber = subscriber(log_dir, rust_log.as_deref())?;
    #[cfg(any(debug_assertions, feature = "dev-diagnostics"))]
    {
        let diagnostics = crate::diagnostics::init(data_dir)?;
        subscriber
            .with(diagnostics)
            .try_init()
            .context("a global logger was already installed")
    }
    #[cfg(not(any(debug_assertions, feature = "dev-diagnostics")))]
    {
        let _ = data_dir;
        subscriber
            .try_init()
            .context("a global logger was already installed")
    }
}

/// Builds the file + stderr subscriber without installing it.
///
/// The file writer is blocking on purpose: on macOS GPUI quits through
/// `exit()`, so a background writer's queue would never be flushed and the
/// last lines (often the interesting ones) would be lost.
fn subscriber(
    log_dir: &Path,
    rust_log: Option<&str>,
) -> anyhow::Result<impl Subscriber + Send + Sync + use<>> {
    // The appender prunes old files before its first write and complains on
    // stderr when the directory is missing, so create it first.
    fs::create_dir_all(log_dir)
        .with_context(|| format!("could not create {}", log_dir.display()))?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(FILE_PREFIX)
        .filename_suffix(FILE_SUFFIX)
        .max_log_files(MAX_LOG_FILES)
        .build(log_dir)
        .with_context(|| format!("could not open a log file in {}", log_dir.display()))?;

    let file = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(appender)
        .with_filter(filter(rust_log, LevelFilter::INFO).and(FilePrivacy));
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(filter(rust_log, LevelFilter::WARN));

    Ok(tracing_subscriber::registry().with(file).with(stderr))
}

/// Keep transport diagnostics that can expose extension-chosen hostnames
/// out of the file. This cap also applies to explicit target directives.
struct FilePrivacy;

impl<S: Subscriber> Filter<S> for FilePrivacy {
    fn enabled(&self, metadata: &Metadata<'_>, _: &LayerContext<'_, S>) -> bool {
        file_allows(metadata)
    }

    fn event_enabled(&self, event: &Event<'_>, _: &LayerContext<'_, S>) -> bool {
        // Bridged log records carry their actual target in event fields.
        event.normalized_metadata().as_ref().is_none_or(file_allows)
    }
}

pub(crate) fn file_allows(metadata: &Metadata<'_>) -> bool {
    *metadata.level() <= Level::INFO
        || !matches!(
            metadata.target().split("::").next(),
            Some("reqwest" | "hyper" | "hyper_util")
        )
}

/// `RUST_LOG` when given (invalid directives are skipped), else `default`.
fn filter(rust_log: Option<&str>, default: LevelFilter) -> EnvFilter {
    let builder = EnvFilter::builder().with_default_directive(default.into());
    match rust_log {
        Some(directives) => builder.parse_lossy(directives),
        None => builder.parse_lossy(""),
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::subscriber;
    use tracing_subscriber::util::SubscriberInitExt as _;

    /// Logs one INFO and one DEBUG line into a fresh dir and returns the
    /// names of the files created and the text written.
    fn log_lines(rust_log: Option<&str>) -> (Vec<String>, String) {
        let dir = tempfile::tempdir().unwrap();
        let subscriber = subscriber(dir.path(), rust_log).unwrap();
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("info line");
            tracing::debug!("debug line");
        });

        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let text = names
            .iter()
            .map(|name| fs::read_to_string(dir.path().join(name)).unwrap())
            .collect();
        (names, text)
    }

    #[test]
    fn writes_a_dated_file_at_info_by_default() {
        let (names, text) = log_lines(None);

        assert_eq!(names.len(), 1, "one log file: {names:?}");
        let name = names.first().unwrap();
        let date = name
            .strip_prefix("autumn.")
            .and_then(|rest| rest.strip_suffix(".log"))
            .unwrap_or_default();
        assert_eq!(date.len(), "YYYY-MM-DD".len(), "dated file name: {name}");
        assert!(text.contains("info line"), "INFO reaches the file");
        assert!(!text.contains("debug line"), "DEBUG is filtered by default");
    }

    #[test]
    fn rust_log_debug_puts_debug_lines_in_the_file() {
        let (_, text) = log_lines(Some("debug"));

        assert!(
            text.contains("debug line"),
            "RUST_LOG=debug reaches the file"
        );
    }

    #[tokio::test]
    async fn a_guarded_request_never_writes_its_hostname_to_the_debug_file() {
        use axum::{Router, routing::get};
        use net::{DeclaredHost, ExtensionHosts, GuardedClient, Method, Request};

        let dir = tempfile::tempdir().unwrap();
        let _subscriber = subscriber(dir.path(), Some("debug")).unwrap().set_default();
        let hostname = "extension-destination-marker.test";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new().route("/", get(|| async { "ok" }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = GuardedClient::builder()
            .allow_loopback()
            .static_dns([(hostname, vec![std::net::Ipv4Addr::LOCALHOST.into()])])
            .build()
            .unwrap();
        let hosts =
            ExtensionHosts::new("logging-test", vec![DeclaredHost::parse(hostname).unwrap()]);

        let request = Request::new(Method::Get, format!("http://{hostname}:{port}/"));
        let response = client.send(&hosts, request).await.unwrap();
        assert_eq!(response.status(), 200);
        tracing::debug!("guarded request finished");
        server.abort();

        let logged: String = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        assert!(
            logged.contains("guarded request finished"),
            "debug logs reach the file"
        );
        assert!(
            !logged.contains(hostname),
            "destination leaked into the log file"
        );
    }

    #[test]
    fn missing_log_dir_is_created() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("logs");

        let _subscriber = subscriber(&dir, None).unwrap();

        assert!(Path::new(&dir).is_dir(), "the appender creates logs/");
    }

    /// The #65 acceptance check: grepping the log dir after a login finds
    /// no token, even with TRACE enabled.
    #[test]
    fn a_login_never_writes_the_token_to_the_logs() {
        use std::sync::Mutex;

        use auth::{AniListAuth, Keychain, KeychainError};
        use axum::{Json, Router, routing::post};

        #[derive(Default)]
        struct MemoryKeychain(Mutex<Option<String>>);
        impl Keychain for MemoryKeychain {
            fn get(&self) -> Result<Option<String>, KeychainError> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn set(&self, token: &str) -> Result<(), KeychainError> {
                *self.0.lock().unwrap() = Some(token.to_owned());
                Ok(())
            }
            fn delete(&self) -> Result<(), KeychainError> {
                self.0.lock().unwrap().take();
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let subscriber = subscriber(dir.path(), Some("trace")).unwrap();
        let token = "header.eyJleHAiOjIxMDAwMDAwMDB9.unique-marker.signature";
        tracing::subscriber::with_default(subscriber, || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let viewer = serde_json::json!({
                    "data": {"Viewer": {"id": 1, "name": "TestUser", "avatar": null}}
                });
                let app = Router::new().route(
                    "/",
                    post(move || {
                        let viewer = viewer.clone();
                        async move { Json(viewer) }
                    }),
                );
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}/", listener.local_addr().unwrap());
                tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
                let http = net::Client::builder()
                    .host("127.0.0.1", 6000, 100, net::HostKind::AniList)
                    .max_retries(0)
                    .build()
                    .unwrap();
                let auth = AniListAuth::with_endpoint(
                    http,
                    endpoint,
                    std::sync::Arc::new(MemoryKeychain::default()),
                );
                auth.login(token, std::time::SystemTime::UNIX_EPOCH)
                    .await
                    .unwrap();
            });
            tracing::info!("login attempt finished");
        });

        let logged: String = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        assert!(
            logged.contains("login attempt finished"),
            "logs were written"
        );
        assert!(
            !logged.contains("eyJleHAi") && !logged.contains("unique-marker"),
            "the token must never appear in the logs"
        );
    }
}
