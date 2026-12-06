//! Local-only diagnostics for development builds: crash reports and a short
//! error log under `<data>/diagnostics/`. Nothing here leaves the machine.

use std::{
    backtrace::Backtrace,
    fs::{self, OpenOptions},
    io::Write as _,
    panic::PanicHookInfo,
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::Context as _;
use tracing::{Event, Level, Subscriber, field::Visit};
use tracing_log::NormalizeEvent as _;
use tracing_subscriber::layer::{Context as LayerContext, Layer};

/// Where crash reports and the error log live, under the data dir.
const DIR_NAME: &str = "diagnostics";
const CRASH_PREFIX: &str = "crash-";
const CRASH_SUFFIX: &str = ".txt";
const ERROR_LOG: &str = "errors.log";

/// Creates the diagnostics directory, installs the panic hook and returns the
/// layer that records ERROR events. Called only in debug builds.
pub(crate) fn init(data_dir: &Path) -> anyhow::Result<ErrorLayer> {
    let dir = data_dir.join(DIR_NAME);
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    install_panic_hook(&dir, data_dir);
    Ok(ErrorLayer::new(&dir, data_dir))
}

/// A panic must never take the app down a second time from inside the hook, so
/// every step here handles its own failure. The previous hook still runs.
fn install_panic_hook(dir: &Path, data_dir: &Path) {
    let dir = dir.to_path_buf();
    let data_dir = data_dir.to_path_buf();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let stamp = timestamp();
        let report = Report::from_hook(info);
        let text = render(&report, &stamp, home_dir().as_deref(), &data_dir);
        let name = format!("{CRASH_PREFIX}{stamp}{CRASH_SUFFIX}");
        // The main log sees the panic too, so a failed write is not fatal.
        let _ = fs::write(dir.join(name), text);
        previous(info);
    }));
}

fn home_dir() -> Option<String> {
    std::env::var("HOME").ok().filter(|home| !home.is_empty())
}

/// Unix seconds plus nanoseconds: unique enough for two panics in one second.
fn timestamp() -> String {
    let since_epoch = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "{}-{:09}",
        since_epoch.as_secs(),
        since_epoch.subsec_nanos()
    )
}

/// The fields of a panic turned into plain text before any file I/O.
struct Report {
    message: String,
    location: String,
    thread: String,
    backtrace: String,
}

impl Report {
    fn from_hook(info: &PanicHookInfo<'_>) -> Self {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_owned());
        let location = info.location().map_or_else(
            || "unknown location".to_owned(),
            |loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
        );
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        Self {
            message,
            location,
            thread,
            backtrace: Backtrace::force_capture().to_string(),
        }
    }
}

fn render(report: &Report, stamp: &str, home: Option<&str>, data_dir: &Path) -> String {
    let text = format!(
        "Autumn {} crash report\n\
         time: {stamp}\n\
         target: {}-{}\n\
         thread: {}\n\
         panic: {}\n\
         at: {}\n\
         backtrace:\n{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        report.thread,
        report.message,
        report.location,
        report.backtrace,
    );
    redact(&text, home, data_dir)
}

/// Replace the user's home and app data paths so a report can be shared
/// without naming their library or account.
fn redact(text: &str, home: Option<&str>, data_dir: &Path) -> String {
    let mut redacted = text.to_owned();
    let data = data_dir.to_string_lossy();
    if !data.is_empty() {
        redacted = redacted.replace(data.as_ref(), "<data>");
    }
    if let Some(home) = home {
        redacted = redacted.replace(home, "<home>");
    }
    redacted
}

/// Records ERROR events in `<data>/diagnostics/errors.log`. Filtering matches
/// the file layer in [`crate::logging`], so hostnames and tokens stay out.
#[derive(Debug)]
pub(crate) struct ErrorLayer {
    dir: PathBuf,
    data_dir: PathBuf,
}

impl ErrorLayer {
    /// Writes to `dir`, assuming the caller created it.
    pub(crate) fn new(dir: &Path, data_dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            data_dir: data_dir.to_path_buf(),
        }
    }
}

impl<S: Subscriber> Layer<S> for ErrorLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: LayerContext<'_, S>) {
        if *event.metadata().level() != Level::ERROR {
            return;
        }
        let normalized = event.normalized_metadata();
        let metadata = normalized.as_ref().unwrap_or_else(|| event.metadata());
        if !crate::logging::file_allows(metadata) {
            return;
        }
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let Some(message) = visitor.message else {
            return;
        };
        let text = format!(
            "{} {}\n",
            timestamp(),
            redact(&message, home_dir().as_deref(), &self.data_dir)
        );
        // Reporting a failed write through `tracing` would re-enter this layer.
        let _ = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(ERROR_LOG))
            .and_then(|mut file| file.write_all(text.as_bytes()));
    }
}

#[derive(Default)]
struct MessageVisitor {
    message: Option<String>,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use tracing::{error, info, warn};
    use tracing_subscriber::{Registry, layer::SubscriberExt as _};

    use super::{ErrorLayer, Report, init, redact, render};

    #[test]
    fn crash_report_records_the_panic_and_redacts_paths() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let home = "/Users/someone";
        let report = Report {
            message: format!("boom in {home}/library/show.mkv"),
            location: "src/main.rs:42:5".to_owned(),
            thread: "main".to_owned(),
            backtrace: "a stack frame".to_owned(),
        };

        let text = render(&report, "stamp", Some(home), &data);

        assert!(text.contains("crash report"), "header: {text}");
        assert!(text.contains("target: macos-aarch64"), "target: {text}");
        assert!(text.contains("thread: main"), "thread: {text}");
        assert!(
            text.contains("panic: boom in <home>/library/show.mkv"),
            "message: {text}"
        );
        assert!(!text.contains(home), "home path leaked: {text}");
        assert!(text.contains("at: src/main.rs:42:5"), "location: {text}");
        assert!(text.contains("a stack frame"), "backtrace: {text}");
    }

    #[test]
    fn redaction_replaces_the_app_data_path() {
        let data = Path::new("/Users/someone/Library/Application Support/dev.buildxlabs.Autumn");
        let text = format!("database at {}/autumn.db", data.display());

        let redacted = redact(&text, None, data);

        assert_eq!(redacted, "database at <data>/autumn.db");
    }

    #[test]
    fn redaction_replaces_a_data_dir_under_home() {
        let home = "/Users/someone";
        let data = Path::new("/Users/someone/Library/Application Support/dev.buildxlabs.Autumn");

        let text = format!("db at {}/autumn.db, notes at {home}/notes", data.display());

        let redacted = redact(&text, Some(home), data);

        assert_eq!(redacted, "db at <data>/autumn.db, notes at <home>/notes");
    }

    #[test]
    fn a_panic_writes_one_crash_report() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let _layer = init(&data).unwrap();

        let result = std::panic::catch_unwind(|| {
            let failed = false;
            assert!(failed, "unique crash marker");
        });
        assert!(result.is_err(), "the panic reached the hook");

        let dir = data.join("diagnostics");
        let files: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert!(!files.is_empty(), "a crash report was written");
        let reports: String = files
            .iter()
            .map(|path| fs::read_to_string(path).unwrap())
            .collect();
        assert!(
            reports.contains("unique crash marker"),
            "the report names the panic: {reports}"
        );
    }

    #[test]
    fn the_error_log_keeps_errors_but_not_info_or_warnings() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let dir = data.join("diagnostics");
        fs::create_dir_all(&dir).unwrap();
        let layer = ErrorLayer::new(&dir, &data);
        tracing::subscriber::with_default(Registry::default().with(layer), || {
            error!(target: "autumn::test", "a real error");
            warn!(target: "autumn::test", "only a warning");
            info!(target: "autumn::test", "only info");
        });

        let text = fs::read_to_string(dir.join("errors.log")).unwrap();
        assert!(text.contains("a real error"), "errors are kept: {text}");
        assert!(
            !text.contains("only a warning"),
            "warnings are skipped: {text}"
        );
        assert!(!text.contains("only info"), "info is skipped: {text}");
    }
}
