//! Engine fakes for store and screen tests (#58, #61).
//!
//! Screens reach the engine only through ui-state stores, so their test
//! fakes live here with the stores rather than in `ui-screens`.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::SystemTime,
};

use db::{Continuity, LocalFile, ResumePoint, ScanSummary, Visibility};
use domain::{ExtensionId, ExternalId, ListEntry, MediaId, MediaKind, PlaybackControl};
use engine::{
    BoxFuture, EngineError, EngineServices, ExtensionSummary as EngineExtensionSummary,
    LibraryMediaInfo, ListedEntry, PlayRequest, ReviewedCandidate,
};
use extensions::{
    EntryProblem, EntryState, InstallOutcome, InstallSource, InstallSummary, MarketplaceEntry,
    PayloadDiff, PreparedInstall, RepositoryError, RepositorySummary, SettingField, SettingKind,
    UpdateCheck, UpdateError, UpdateReview, UpdateState, normalize_https_url,
};
use metadata::{AiringEpisode, Cached, HomeLoad, Load, MediaDetail};

use crate::{
    InstallOrigin, InstallPreview, MarketplaceItem, MarketplaceItemState, RepositoryInfo,
    UpdateReviewView,
};

/// The canned library snapshot a Home fake serves: files, media, resume
/// points and the airing schedule.
type LibrarySnapshot = (
    Vec<LocalFile>,
    Vec<LibraryMediaInfo>,
    Vec<ResumePoint>,
    Vec<AiringEpisode>,
);

/// An engine service whose calls never resolve, for tests that only need a
/// store to construct without loading data.
#[derive(Debug)]
pub struct PendingServices;

impl Default for PendingServices {
    fn default() -> Self {
        Self
    }
}

/// Returns a pending engine fake behind the service trait.
#[must_use]
pub fn pending_services() -> Arc<dyn EngineServices> {
    Arc::new(PendingServices)
}

/// An engine fake that serves one Entry detail and records its saves. The
/// Home calls stay pending unless a test configures them.
#[derive(Debug, Clone)]
pub struct CannedServices {
    detail: MediaDetail,
    saved: Arc<Mutex<Vec<ListEntry>>>,
    /// Whether the Home catalog load fails; otherwise it stays pending.
    home_fails: bool,
    /// The Home collection, when a test serves one.
    collection: Option<Vec<ListedEntry>>,
    /// The local library the Home library widgets serve.
    library: Option<LibrarySnapshot>,
}

impl CannedServices {
    /// Serves `detail` from the Entry store.
    #[must_use]
    pub fn new(detail: MediaDetail) -> Self {
        Self {
            detail,
            saved: Arc::new(Mutex::new(Vec::new())),
            home_fails: false,
            collection: None,
            library: None,
        }
    }

    /// Fails the Home catalog load, so its three sections show errors.
    #[must_use]
    pub fn home_fails(mut self) -> Self {
        self.home_fails = true;
        self
    }

    /// Serves `entries` as the Home collection, and no missed sequels.
    #[must_use]
    pub fn collection(mut self, entries: Vec<ListedEntry>) -> Self {
        self.collection = Some(entries);
        self
    }

    /// Serves the Home library widgets from one canned snapshot.
    #[must_use]
    pub fn library(
        mut self,
        files: Vec<LocalFile>,
        media: Vec<LibraryMediaInfo>,
        resume: Vec<ResumePoint>,
        schedule: Vec<AiringEpisode>,
    ) -> Self {
        self.library = Some((files, media, resume, schedule));
        self
    }

    /// The entries handed to `save_entry`, oldest first.
    #[must_use]
    pub fn saved(&self) -> Vec<ListEntry> {
        self.saved
            .lock()
            .map_or_else(|_| Vec::new(), |saved| saved.clone())
    }
}

/// Returns a canned engine fake behind the service trait.
#[must_use]
pub fn canned_services(detail: MediaDetail) -> Arc<dyn EngineServices> {
    Arc::new(CannedServices::new(detail))
}

impl EngineServices for CannedServices {
    fn detail(&self, _anilist_id: u32) -> BoxFuture<Result<Load<MediaDetail>, EngineError>> {
        let detail = self.detail.clone();
        Box::pin(async move {
            Ok(Load {
                cached: metadata::Cached {
                    value: detail,
                    updated_at: std::time::SystemTime::now(),
                    offline: false,
                },
                refresh: None,
            })
        })
    }

    fn local_media(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<Option<MediaId>, EngineError>> {
        Box::pin(async move { Ok(Some(MediaId::new(1))) })
    }

    fn local_entry(&self, _media: MediaId) -> BoxFuture<Result<Option<ListEntry>, EngineError>> {
        Box::pin(async move { Ok(None) })
    }

    fn save_entry(&self, entry: &ListEntry) -> BoxFuture<Result<ListEntry, EngineError>> {
        let entry = entry.clone();
        let saved = Arc::clone(&self.saved);
        Box::pin(async move {
            if let Ok(mut saved) = saved.lock() {
                saved.push(entry.clone());
            }
            Ok(entry)
        })
    }

    fn mint(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<MediaId, EngineError>> {
        Box::pin(async move { Ok(MediaId::new(1)) })
    }

    fn home(&self) -> BoxFuture<Result<Load<HomeLoad>, EngineError>> {
        if self.home_fails {
            Box::pin(async { Err(EngineError::Metadata(metadata::Error::NotFound)) })
        } else {
            Box::pin(std::future::pending())
        }
    }

    fn collection(&self, _kind: MediaKind) -> BoxFuture<Result<Vec<ListedEntry>, EngineError>> {
        match self.collection.clone() {
            Some(entries) => Box::pin(async move { Ok(entries) }),
            None => Box::pin(std::future::pending()),
        }
    }

    fn missed_sequels(
        &self,
        _kind: MediaKind,
    ) -> BoxFuture<Result<Vec<metadata::MediaSummary>, EngineError>> {
        if self.collection.is_some() {
            Box::pin(async { Ok(Vec::new()) })
        } else {
            Box::pin(std::future::pending())
        }
    }

    fn all_library_files(&self) -> BoxFuture<Result<Vec<LocalFile>, EngineError>> {
        let files = self
            .library
            .as_ref()
            .map_or_else(Vec::new, |(files, _, _, _)| files.clone());
        Box::pin(async move { Ok(files) })
    }

    fn library_media_info(&self) -> BoxFuture<Result<Vec<LibraryMediaInfo>, EngineError>> {
        let media = self
            .library
            .as_ref()
            .map_or_else(Vec::new, |(_, media, _, _)| media.clone());
        Box::pin(async move { Ok(media) })
    }

    fn resume_points(&self) -> BoxFuture<Result<Vec<ResumePoint>, EngineError>> {
        let resume = self
            .library
            .as_ref()
            .map_or_else(Vec::new, |(_, _, resume, _)| resume.clone());
        Box::pin(async move { Ok(resume) })
    }

    fn airing_schedule(&self) -> BoxFuture<Result<Load<Vec<AiringEpisode>>, EngineError>> {
        let schedule = self
            .library
            .as_ref()
            .map_or_else(Vec::new, |(_, _, _, schedule)| schedule.clone());
        Box::pin(async move {
            Ok(Load {
                cached: Cached {
                    value: schedule,
                    updated_at: std::time::SystemTime::UNIX_EPOCH,
                    offline: false,
                },
                refresh: None,
            })
        })
    }
}

impl EngineServices for PendingServices {
    fn detail(&self, _anilist_id: u32) -> BoxFuture<Result<Load<MediaDetail>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_media(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<Option<MediaId>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_entry(&self, _media: MediaId) -> BoxFuture<Result<Option<ListEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn save_entry(&self, _entry: &ListEntry) -> BoxFuture<Result<ListEntry, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn mint(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<MediaId, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn home(&self) -> BoxFuture<Result<Load<HomeLoad>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn collection(&self, _kind: MediaKind) -> BoxFuture<Result<Vec<ListedEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn missed_sequels(
        &self,
        _kind: MediaKind,
    ) -> BoxFuture<Result<Vec<metadata::MediaSummary>, EngineError>> {
        Box::pin(std::future::pending())
    }
}

/// A library command recorded by [`LibraryServices`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LibraryCommand {
    /// A manual match of one file to an AniList media.
    Match {
        /// The file to match.
        path: PathBuf,
        /// The AniList media chosen by the user.
        anilist_id: u32,
        /// The episode, when the dialog supplied one.
        episode: Option<u32>,
    },
    /// A file marked as ignored.
    Ignore(PathBuf),
}

/// An engine fake that records scans and serves a canned library.
#[derive(Debug, Clone, Default)]
pub struct LibraryServices {
    scans: Arc<AtomicUsize>,
    summary: Arc<Mutex<Option<ScanSummary>>>,
    summaries: Arc<Mutex<Vec<ScanSummary>>>,
    media_info: Arc<Mutex<Vec<LibraryMediaInfo>>>,
    files: Arc<Mutex<Vec<LocalFile>>>,
    commands: Arc<Mutex<Vec<LibraryCommand>>>,
    failing: Arc<AtomicBool>,
}

impl LibraryServices {
    /// Serves `summary` and `files` from the library calls.
    #[must_use]
    pub fn new(summary: ScanSummary, files: Vec<LocalFile>) -> Self {
        Self {
            scans: Arc::new(AtomicUsize::new(0)),
            summary: Arc::new(Mutex::new(Some(summary))),
            summaries: Arc::new(Mutex::new(Vec::new())),
            media_info: Arc::new(Mutex::new(Vec::new())),
            files: Arc::new(Mutex::new(files)),
            commands: Arc::new(Mutex::new(Vec::new())),
            failing: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Serves `summaries` as the stored scan log.
    #[must_use]
    pub fn with_summaries(mut self, summaries: Vec<ScanSummary>) -> Self {
        self.summaries = Arc::new(Mutex::new(summaries));
        self
    }

    /// Replaces the canned log, for tests where a newer scan is inserted.
    pub fn set_summaries(&self, summaries: Vec<ScanSummary>) {
        if let Ok(mut slot) = self.summaries.lock() {
            *slot = summaries;
        }
    }

    /// Serves `media_info` for Entry links in the summaries screen.
    #[must_use]
    pub fn with_media(mut self, media_info: Vec<LibraryMediaInfo>) -> Self {
        self.media_info = Arc::new(Mutex::new(media_info));
        self
    }

    /// How many scans were requested.
    #[must_use]
    pub fn scan_count(&self) -> usize {
        self.scans.load(Ordering::SeqCst)
    }

    /// Makes the log load and the match and ignore commands fail from now on.
    pub fn fail_calls(&self) {
        self.failing.store(true, Ordering::SeqCst);
    }

    /// The result of a call, failed after [`Self::fail_calls`].
    fn outcome<T>(failing: &AtomicBool, value: T) -> Result<T, EngineError> {
        if failing.load(Ordering::SeqCst) {
            Err(EngineError::ActivePlatform(
                "the fake engine failed".to_owned(),
            ))
        } else {
            Ok(value)
        }
    }

    /// The match and ignore commands that reached the engine, oldest first.
    #[must_use]
    pub fn commands(&self) -> Vec<LibraryCommand> {
        self.commands
            .lock()
            .map_or_else(|_| Vec::new(), |commands| commands.clone())
    }
}

impl EngineServices for LibraryServices {
    fn detail(&self, _anilist_id: u32) -> BoxFuture<Result<Load<MediaDetail>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_media(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<Option<MediaId>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_entry(&self, _media: MediaId) -> BoxFuture<Result<Option<ListEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn save_entry(&self, _entry: &ListEntry) -> BoxFuture<Result<ListEntry, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn mint(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<MediaId, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn home(&self) -> BoxFuture<Result<Load<HomeLoad>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn collection(&self, _kind: MediaKind) -> BoxFuture<Result<Vec<ListedEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn missed_sequels(
        &self,
        _kind: MediaKind,
    ) -> BoxFuture<Result<Vec<metadata::MediaSummary>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn start_scan(&self) -> BoxFuture<Result<(), EngineError>> {
        self.scans.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }

    fn latest_scan_summary(&self) -> BoxFuture<Result<Option<ScanSummary>, EngineError>> {
        let summary = self
            .summary
            .lock()
            .map_or_else(|_| None, |summary| summary.clone());
        Box::pin(async move { Ok(summary) })
    }

    fn library_media(&self) -> BoxFuture<Result<Vec<MediaId>, EngineError>> {
        let media: Vec<MediaId> = self.files.lock().map_or_else(
            |_| Vec::new(),
            |files| {
                let mut ids: Vec<MediaId> = files.iter().filter_map(|file| file.media_id).collect();
                ids.sort_by_key(|id| id.get());
                ids.dedup();
                ids
            },
        );
        Box::pin(async move { Ok(media) })
    }

    fn all_library_files(&self) -> BoxFuture<Result<Vec<LocalFile>, EngineError>> {
        let files = self
            .files
            .lock()
            .map_or_else(|_| Vec::new(), |files| files.clone());
        Box::pin(async move { Ok(files) })
    }

    fn library_files(&self, media: MediaId) -> BoxFuture<Result<Vec<LocalFile>, EngineError>> {
        let files: Vec<LocalFile> = self.files.lock().map_or_else(
            |_| Vec::new(),
            |files| {
                files
                    .iter()
                    .filter(|file| file.media_id == Some(media))
                    .cloned()
                    .collect()
            },
        );
        Box::pin(async move { Ok(files) })
    }

    fn summaries(&self) -> BoxFuture<Result<Vec<ScanSummary>, EngineError>> {
        let summaries = self
            .summaries
            .lock()
            .map_or_else(|_| Vec::new(), |summaries| summaries.clone());
        let failing = Arc::clone(&self.failing);
        Box::pin(async move { Self::outcome(&failing, summaries) })
    }

    fn library_media_info(&self) -> BoxFuture<Result<Vec<LibraryMediaInfo>, EngineError>> {
        let media = self
            .media_info
            .lock()
            .map_or_else(|_| Vec::new(), |media| media.clone());
        Box::pin(async move { Ok(media) })
    }

    fn manual_match(
        &self,
        paths: &[PathBuf],
        anilist_id: u32,
        episode: Option<u32>,
    ) -> BoxFuture<Result<usize, EngineError>> {
        // Recorded when the future runs, so a dropped command never counts.
        let (commands, failing) = (Arc::clone(&self.commands), Arc::clone(&self.failing));
        let path = paths.first().cloned();
        Box::pin(async move {
            if let (Ok(mut commands), Some(path)) = (commands.lock(), path) {
                commands.push(LibraryCommand::Match {
                    path,
                    anilist_id,
                    episode,
                });
            }
            Self::outcome(&failing, 1)
        })
    }

    fn ignore_file(&self, path: &std::path::Path) -> BoxFuture<Result<usize, EngineError>> {
        let (commands, failing) = (Arc::clone(&self.commands), Arc::clone(&self.failing));
        let path = path.to_path_buf();
        Box::pin(async move {
            if let Ok(mut commands) = commands.lock() {
                commands.push(LibraryCommand::Ignore(path));
            }
            Self::outcome(&failing, 1)
        })
    }
}

/// One playback command sent through a store, recorded for command tests.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
#[expect(clippy::large_enum_variant, reason = "a play request is the payload")]
pub enum PlaybackCall {
    /// A play request.
    Play(PlayRequest),
    /// A stop request.
    Stop,
    /// A retry of a failed progress sync.
    Retry(MediaId, u32),
    /// A play/pause command.
    Pause(PlaybackControl),
    /// An absolute seek, in seconds.
    Seek(f64),
    /// A request to skip the current chapter.
    SkipChapter,
    /// Play the next episode now, during its countdown.
    PlayNextNow,
    /// Cancel the next-episode countdown.
    CancelAutoNext,
}

/// An engine fake that records playback commands; other calls stay pending.
#[derive(Debug, Default, Clone)]
pub struct PlaybackServices {
    calls: Arc<Mutex<Vec<PlaybackCall>>>,
}

impl PlaybackServices {
    /// The commands received, oldest first.
    #[must_use]
    pub fn calls(&self) -> Vec<PlaybackCall> {
        self.calls
            .lock()
            .map_or_else(|_| Vec::new(), |calls| calls.clone())
    }
}

impl EngineServices for PlaybackServices {
    fn detail(&self, _anilist_id: u32) -> BoxFuture<Result<Load<MediaDetail>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_media(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<Option<MediaId>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_entry(&self, _media: MediaId) -> BoxFuture<Result<Option<ListEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn save_entry(&self, _entry: &ListEntry) -> BoxFuture<Result<ListEntry, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn mint(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<MediaId, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn home(&self) -> BoxFuture<Result<Load<HomeLoad>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn collection(&self, _kind: MediaKind) -> BoxFuture<Result<Vec<ListedEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn missed_sequels(
        &self,
        _kind: MediaKind,
    ) -> BoxFuture<Result<Vec<metadata::MediaSummary>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn play(&self, request: &PlayRequest) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::Play(request.clone()));
        }
        Box::pin(async { Ok(()) })
    }

    fn stop(&self) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::Stop);
        }
        Box::pin(async { Ok(()) })
    }

    fn retry_sync(&self, media: MediaId, episode: u32) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::Retry(media, episode));
        }
        Box::pin(async { Ok(()) })
    }

    fn set_playback_state(&self, state: PlaybackControl) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::Pause(state));
        }
        Box::pin(async { Ok(()) })
    }

    fn seek(&self, seconds: f64) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::Seek(seconds));
        }
        Box::pin(async { Ok(()) })
    }

    fn skip_chapter(&self) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::SkipChapter);
        }
        Box::pin(async { Ok(()) })
    }

    fn play_next_now(&self) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::PlayNextNow);
        }
        Box::pin(async { Ok(()) })
    }

    fn cancel_auto_next(&self) -> BoxFuture<Result<(), EngineError>> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(PlaybackCall::CancelAutoNext);
        }
        Box::pin(async { Ok(()) })
    }
}

/// A library row for `path`, matched to `media` as `kind` episode `episode`.
#[must_use]
pub fn library_file(path: &str, media: MediaId, kind: &str, episode: Option<u32>) -> LocalFile {
    LocalFile {
        path: path.into(),
        size: 0,
        modified: 0,
        title: None,
        group: None,
        season: None,
        episode,
        kind: kind.to_owned(),
        media_id: Some(media),
        confidence: Some(0.9),
        locked: false,
        ignored: false,
        filler: false,
        shelved: false,
    }
}

/// An engine fake for the Entry Library tab: one media, its files, `AniZip`
/// episode data, a list entry's progress and resume positions.
#[derive(Debug, Clone)]
pub struct EntryLibraryServices {
    media: MediaId,
    files: Arc<Mutex<Vec<LocalFile>>>,
    metadata: Option<metadata::Media>,
    progress: Arc<Mutex<Option<u32>>>,
    continuity: Vec<(u32, Continuity)>,
    commands: Arc<Mutex<Vec<EntryLibraryCommand>>>,
}

/// A bulk action recorded by [`EntryLibraryServices`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntryLibraryCommand {
    /// A file's lock set or cleared.
    Lock(PathBuf, db::FileFlag),
    /// Files matched to another AniList media.
    Match(Vec<PathBuf>, u32),
    /// Files moved to the trash, in one call.
    Trash(Vec<PathBuf>),
}

impl EntryLibraryServices {
    /// The bulk actions that reached the engine, oldest first.
    #[must_use]
    pub fn commands(&self) -> Vec<EntryLibraryCommand> {
        self.commands
            .lock()
            .map_or_else(|_| Vec::new(), |commands| commands.clone())
    }

    fn record(&self, command: EntryLibraryCommand) -> BoxFuture<Result<usize, EngineError>> {
        let commands = Arc::clone(&self.commands);
        Box::pin(async move {
            if let Ok(mut commands) = commands.lock() {
                commands.push(command);
            }
            Ok(1)
        })
    }

    /// Serves `files` as the local files of `media`, the media behind every
    /// AniList id.
    #[must_use]
    pub fn new(media: MediaId, files: Vec<LocalFile>) -> Self {
        Self {
            media,
            files: Arc::new(Mutex::new(files)),
            metadata: None,
            progress: Arc::new(Mutex::new(None)),
            continuity: Vec::new(),
            commands: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Serves `metadata` as the media's `AniZip` episode data.
    #[must_use]
    pub fn with_metadata(mut self, metadata: metadata::Media) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Serves a list entry at `progress` episodes watched.
    #[must_use]
    pub fn with_progress(self, progress: u32) -> Self {
        self.set_progress(progress);
        self
    }

    /// Changes the list entry's progress, as a playback sync would.
    pub fn set_progress(&self, progress: u32) {
        if let Ok(mut slot) = self.progress.lock() {
            *slot = Some(progress);
        }
    }

    /// Serves `continuity` as the saved resume positions.
    #[must_use]
    pub fn with_continuity(mut self, continuity: Vec<(u32, Continuity)>) -> Self {
        self.continuity = continuity;
        self
    }

    /// Replaces the served files, as a scan or a library action would.
    pub fn set_files(&self, files: Vec<LocalFile>) {
        if let Ok(mut slot) = self.files.lock() {
            *slot = files;
        }
    }
}

impl EngineServices for EntryLibraryServices {
    fn detail(&self, _anilist_id: u32) -> BoxFuture<Result<Load<MediaDetail>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_media(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<Option<MediaId>, EngineError>> {
        let media = self.media;
        Box::pin(async move { Ok(Some(media)) })
    }

    fn local_entry(&self, media: MediaId) -> BoxFuture<Result<Option<ListEntry>, EngineError>> {
        let progress = self.progress.lock().map_or(None, |slot| *slot);
        Box::pin(async move {
            Ok(progress.map(|progress| ListEntry {
                media,
                status: domain::ListStatus::Current,
                score: domain::Score::UNSCORED,
                progress,
                progress_volumes: 0,
                repeat: 0,
                started_at: domain::FuzzyDate::UNKNOWN,
                completed_at: domain::FuzzyDate::UNKNOWN,
                notes: String::new(),
                private: false,
                priority: 0,
                advanced_scores: domain::AdvancedScores::default(),
                custom_lists: Vec::new(),
                hidden_from_status_lists: false,
                created_at: std::time::SystemTime::UNIX_EPOCH,
                updated_at: std::time::SystemTime::UNIX_EPOCH,
            }))
        })
    }

    fn save_entry(&self, _entry: &ListEntry) -> BoxFuture<Result<ListEntry, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn mint(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<MediaId, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn home(&self) -> BoxFuture<Result<Load<HomeLoad>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn collection(&self, _kind: MediaKind) -> BoxFuture<Result<Vec<ListedEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn missed_sequels(
        &self,
        _kind: MediaKind,
    ) -> BoxFuture<Result<Vec<metadata::MediaSummary>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn library_files(&self, media: MediaId) -> BoxFuture<Result<Vec<LocalFile>, EngineError>> {
        let files: Vec<LocalFile> = self.files.lock().map_or_else(
            |_| Vec::new(),
            |files| {
                files
                    .iter()
                    .filter(|file| file.media_id == Some(media))
                    .cloned()
                    .collect()
            },
        );
        Box::pin(async move { Ok(files) })
    }

    fn episode_metadata(
        &self,
        _anilist_id: u32,
    ) -> BoxFuture<Result<Option<metadata::Media>, EngineError>> {
        let metadata = self.metadata.clone();
        Box::pin(async move { Ok(metadata) })
    }

    fn continuity(
        &self,
        _media: MediaId,
    ) -> BoxFuture<Result<Vec<(u32, Continuity)>, EngineError>> {
        let continuity = self.continuity.clone();
        Box::pin(async move { Ok(continuity) })
    }

    fn set_library_lock(
        &self,
        path: &std::path::Path,
        flag: db::FileFlag,
    ) -> BoxFuture<Result<usize, EngineError>> {
        self.record(EntryLibraryCommand::Lock(path.to_path_buf(), flag))
    }

    fn manual_match(
        &self,
        paths: &[PathBuf],
        anilist_id: u32,
        _episode: Option<u32>,
    ) -> BoxFuture<Result<usize, EngineError>> {
        self.record(EntryLibraryCommand::Match(paths.to_vec(), anilist_id))
    }

    fn trash_library_files(&self, paths: &[PathBuf]) -> BoxFuture<Result<usize, EngineError>> {
        self.record(EntryLibraryCommand::Trash(paths.to_vec()))
    }
}

/// Recorded `save_extension_settings` calls.
type SavedSettings = Vec<(ExtensionId, Vec<(String, extensions::SettingChange)>)>;

/// An engine fake that serves a canned installed-extension list, update
/// offers (#312), repositories, Marketplace listings and install flows (#315).
/// Clones share the canned state, so a test can change it after the store is
/// built.
#[derive(Debug, Clone, Default)]
pub struct ExtensionServices {
    installed: Arc<Mutex<Vec<crate::ExtensionSummary>>>,
    installed_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
    offers: Arc<Mutex<Vec<(ExtensionId, String)>>>,
    update_checks: Arc<Mutex<Vec<(ExtensionId, String, FakeUpdateState)>>>,
    reviews: Arc<Mutex<HashMap<ExtensionId, Result<UpdateReviewView, String>>>>,
    pending_replaces: Arc<Mutex<HashMap<ExtensionId, FakeReplacement>>>,
    repositories: Arc<Mutex<Vec<RepositoryInfo>>>,
    marketplace: Arc<Mutex<Vec<MarketplaceItem>>>,
    prepare_results: Arc<Mutex<HashMap<String, Result<FakePrepareOutcome, String>>>>,
    calls: Arc<Mutex<Vec<(ExtensionCommand, ExtensionId)>>>,
    repo_calls: Arc<Mutex<Vec<RepositoryCommand>>>,
    repository_refresh_errors: Arc<Mutex<HashMap<String, String>>>,
    check_updates_calls: Arc<AtomicUsize>,
    disable_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
    install_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
    apply_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
    installed_fails: Arc<std::sync::atomic::AtomicBool>,
    release_lane_failure: Option<ExtensionId>,
    /// Settings forms served by `extension_settings`.
    settings: Arc<Mutex<std::collections::HashMap<ExtensionId, crate::ExtensionSettingsView>>>,
    playground_packages: Arc<Mutex<std::collections::HashMap<ExtensionId, String>>>,
    playground_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
    playground_requests: Arc<Mutex<Vec<engine::ScratchInput>>>,
    /// Recorded `(id, changes)` `save_extension_settings` calls.
    saved: Arc<Mutex<SavedSettings>>,
    settings_write_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
    settings_writes_started: Arc<AtomicUsize>,
    /// Recorded `(id, host, added)` LAN host calls.
    lan: Arc<Mutex<Vec<(ExtensionId, String, bool)>>>,
}

#[derive(Debug, Clone)]
enum FakeUpdateState {
    Offered(String),
    Incompatible { version: String, reason: String },
}

#[derive(Debug)]
struct FakeReplacement {
    review: UpdateReviewView,
    lease: Weak<()>,
}

#[derive(Debug, Clone)]
enum FakePrepareOutcome {
    Ready(InstallPreview),
    NeedsReplace {
        preview: InstallPreview,
        installed_origin: String,
    },
}

/// An extension lifecycle command a test can assert was called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExtensionCommand {
    /// [`EngineServices::enable_extension`].
    Enable,
    /// [`EngineServices::disable_extension`].
    Disable,
    /// [`EngineServices::reenable_extension`].
    Reenable,
    /// [`EngineServices::clear_extension_error`].
    ClearError,
    /// [`EngineServices::uninstall_extension`].
    Uninstall,
    /// [`EngineServices::install_extension`].
    Install,
    /// [`EngineServices::apply_extension_update`].
    ApplyUpdate,
    /// [`EngineServices::skip_extension_update`].
    SkipUpdate,
    /// [`EngineServices::rollback_extension`].
    Rollback,
}

/// A repository management command a test can assert was called.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RepositoryCommand {
    /// [`EngineServices::add_repository`].
    Add(String),
    /// [`EngineServices::remove_repository`].
    Remove(String),
    /// [`EngineServices::set_repository_visibility`].
    SetVisibility(String, bool),
    /// [`EngineServices::refresh_repository`].
    Refresh(String),
}

impl ExtensionServices {
    /// Installs a package fixture for one scratch-copy source.
    pub fn set_playground_package(&self, id: ExtensionId, json: String) {
        if let Ok(mut packages) = self.playground_packages.lock() {
            packages.insert(id, json);
        }
    }

    /// Keeps the next scratch worker running until this gate receives a message.
    #[must_use]
    pub fn hold_playground_run(&self) -> flume::Sender<()> {
        let (send, receive) = flume::bounded(1);
        if let Ok(mut gate) = self.playground_gate.lock() {
            *gate = Some(receive);
        }
        send
    }

    /// The number of scratch runs started by the screen.
    #[must_use]
    pub fn playground_run_count(&self) -> usize {
        self.playground_requests.lock().map_or(0, |runs| runs.len())
    }

    /// Checks what the last run received through the whole request form.
    #[must_use]
    pub fn playground_received_structured_request(&self) -> bool {
        self.playground_requests.lock().is_ok_and(|runs| {
            runs.last().is_some_and(|run| {
                run.request.keyword == "Frieren"
                && run.request.episode.as_ref().is_some_and(|episode| {
                    episode.season == 1
                    && episode.episode == 2
                    && episode.titles.iter().any(|title| title == "Sousou no Frieren")
                })
                && run.request.absolute_episode == Some(7)
                && run.request.anidb_aid == Some(17_645)
                && run.request.anidb_eid == Some(8)
                && run.settings.lan_host.as_deref() == Some("indexer.local:8080")
                && matches!(run.settings.values.get("token"), Some(engine::ScratchSetting::Value(extensions::SettingValue::Text(value))) if value == "secret-run-token")
            })
        })
    }

    /// Whether the most recent scratch run received the entered test token.
    #[must_use]
    pub fn playground_received_test_secret(&self) -> bool {
        self.playground_requests.lock().is_ok_and(|runs| {
            runs.last().is_some_and(|run| {
                matches!(run.settings.values.get("token"), Some(engine::ScratchSetting::Value(extensions::SettingValue::Text(value))) if value == "secret-run-token")
            })
        })
    }

    /// Makes a release-list search report a failed extension lane.
    #[must_use]
    pub fn with_release_lane_failure(mut self, id: ExtensionId) -> Self {
        self.release_lane_failure = Some(id);
        self
    }

    /// Makes `installed_extensions` return an error when `fails`.
    #[expect(clippy::fn_params_excessive_bools, reason = "a single failure toggle")]
    pub fn set_installed_fails(&self, fails: bool) {
        self.installed_fails
            .store(fails, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many settings writes completed.
    #[must_use]
    pub fn saved_count(&self) -> usize {
        self.saved.lock().map_or(0, |saved| saved.len())
    }

    /// Holds the next settings write open until the test releases it.
    #[must_use]
    pub fn hold_settings_write(&self) -> flume::Sender<()> {
        let (send, receive) = flume::bounded(1);
        if let Ok(mut gate) = self.settings_write_gate.lock() {
            *gate = Some(receive);
        }
        send
    }

    /// How many settings writes have been submitted to the engine.
    #[must_use]
    pub fn settings_writes_started(&self) -> usize {
        self.settings_writes_started.load(Ordering::SeqCst)
    }

    /// The keys written by completed saves, in completion order.
    #[must_use]
    pub fn saved_setting_keys(&self) -> Vec<String> {
        self.saved.lock().map_or_else(
            |_| Vec::new(),
            |saved| {
                saved
                    .iter()
                    .flat_map(|(_, changes)| changes.iter().map(|(key, _)| key.clone()))
                    .collect()
            },
        )
    }

    /// The last completed text write for a non-secret field.
    #[must_use]
    pub fn saved_text_setting(&self, key: &str) -> Option<String> {
        let saved = self.saved.lock().ok()?;
        saved.iter().rev().find_map(|(_, changes)| {
            changes.iter().find_map(|(name, change)| match change {
                extensions::SettingChange::Set(extensions::SettingValue::Text(text))
                    if name == key =>
                {
                    Some(text.clone())
                }
                _ => None,
            })
        })
    }

    /// Whether the last completed write cleared the named field.
    #[must_use]
    pub fn saved_setting_was_cleared(&self, key: &str) -> bool {
        self.saved.lock().is_ok_and(|saved| {
            saved.last().is_some_and(|(_, changes)| {
                changes.iter().any(|(name, change)| {
                    name == key && matches!(change, extensions::SettingChange::Clear)
                })
            })
        })
    }

    /// Serves `view` from `extension_settings` for `id`.
    pub fn set_settings(&self, id: ExtensionId, view: crate::ExtensionSettingsView) {
        if let Ok(mut settings) = self.settings.lock() {
            settings.insert(id, view);
        }
    }

    /// Serves `installed` with no update offers.
    #[must_use]
    pub fn new(installed: Vec<crate::ExtensionSummary>) -> Self {
        Self {
            installed: Arc::new(Mutex::new(installed)),
            ..Self::default()
        }
    }

    /// Seeds the initial added repositories.
    #[must_use]
    pub fn with_repositories(self, repositories: Vec<RepositoryInfo>) -> Self {
        self.set_repositories(repositories);
        self
    }

    /// Seeds the initial Marketplace items.
    #[must_use]
    pub fn with_marketplace(self, items: Vec<MarketplaceItem>) -> Self {
        self.set_marketplace(items);
        self
    }

    /// Every lifecycle command called, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<(ExtensionCommand, ExtensionId)> {
        self.calls.lock().map_or_else(|_| Vec::new(), |c| c.clone())
    }

    /// Every repository command called, in order.
    #[must_use]
    pub fn repo_calls(&self) -> Vec<RepositoryCommand> {
        self.repo_calls
            .lock()
            .map_or_else(|_| Vec::new(), |c| c.clone())
    }

    /// How many times `check_extension_updates` was called.
    #[must_use]
    pub fn check_updates_calls(&self) -> usize {
        self.check_updates_calls.load(Ordering::Relaxed)
    }

    /// Registers a canned `UpdateReviewView` returned by `review_extension_update`
    /// and `replace_extension`.
    #[must_use]
    pub fn with_review(self, review: UpdateReviewView) -> Self {
        self.set_review(review);
        self
    }

    /// Sets the `UpdateReviewView` returned for `review.id`.
    pub fn set_review(&self, review: UpdateReviewView) {
        if let Ok(mut slot) = self.reviews.lock() {
            slot.insert(review.id.clone(), Ok(review));
        }
    }

    /// Records a compatible update offer check result returned by
    /// `check_extension_updates`.
    pub fn set_offered_check(
        &self,
        id: ExtensionId,
        installed: impl Into<String>,
        offered: impl Into<String>,
    ) {
        if let Ok(mut checks) = self.update_checks.lock() {
            checks.retain(|(existing, _, _)| existing != &id);
            checks.push((
                id,
                installed.into(),
                FakeUpdateState::Offered(offered.into()),
            ));
        }
    }

    /// Records an incompatible newer version found during update checks (#316).
    pub fn set_incompatible_check(
        &self,
        id: ExtensionId,
        installed: impl Into<String>,
        version: impl Into<String>,
    ) {
        let version = version.into();
        let reason = format!("{version} needs a newer Autumn");
        if let Ok(mut checks) = self.update_checks.lock() {
            checks.retain(|(existing, _, _)| existing != &id);
            checks.push((
                id,
                installed.into(),
                FakeUpdateState::Incompatible { version, reason },
            ));
        }
    }

    /// Records `command` and returns success.
    fn record(&self, command: ExtensionCommand, id: &ExtensionId) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push((command, id.clone()));
        }
    }

    fn record_repo(&self, command: RepositoryCommand) {
        if let Ok(mut calls) = self.repo_calls.lock() {
            calls.push(command);
        }
    }

    /// Makes a repository refresh fail at the service boundary.
    pub fn fail_repository_refresh(&self, url: &str, reason: &str) {
        if let Ok(mut errors) = self.repository_refresh_errors.lock() {
            errors.insert(url.to_owned(), reason.to_owned());
        }
    }

    /// Holds the next installed snapshot until the sender releases it.
    pub fn pause_next_installed(&self) -> flume::Sender<()> {
        let (release, gate) = flume::bounded(1);
        if let Ok(mut slot) = self.installed_gate.lock() {
            *slot = Some(gate);
        }
        release
    }

    /// Whether the paused installed snapshot has been taken.
    #[must_use]
    pub fn installed_snapshot_started(&self) -> bool {
        self.installed_gate.lock().is_ok_and(|gate| gate.is_none())
    }

    /// Holds the next apply after it starts, before its write.
    pub fn pause_next_apply(&self) -> flume::Sender<()> {
        let (release, gate) = flume::bounded(1);
        if let Ok(mut slot) = self.apply_gate.lock() {
            *slot = Some(gate);
        }
        release
    }

    /// Holds the next install after it starts, before its write.
    pub fn pause_next_install(&self) -> flume::Sender<()> {
        let (release, gate) = flume::bounded(1);
        if let Ok(mut slot) = self.install_gate.lock() {
            *slot = Some(gate);
        }
        release
    }

    #[cfg(test)]
    /// Holds the next disable after it starts, before its write.
    pub(crate) fn pause_next_disable(&self) -> flume::Sender<()> {
        let (release, gate) = flume::bounded(1);
        if let Ok(mut slot) = self.disable_gate.lock() {
            *slot = Some(gate);
        }
        release
    }

    /// Replaces the installed list the next load serves.
    pub fn set_installed(&self, installed: Vec<crate::ExtensionSummary>) {
        if let Ok(mut slot) = self.installed.lock() {
            *slot = installed;
        }
    }

    /// Replaces the pending update offers the next load serves.
    pub fn set_offers(&self, offers: Vec<(ExtensionId, String)>) {
        if let Ok(mut slot) = self.offers.lock() {
            *slot = offers;
        }
    }

    /// Replaces the repositories the next load serves.
    pub fn set_repositories(&self, repositories: Vec<RepositoryInfo>) {
        if let Ok(mut slot) = self.repositories.lock() {
            *slot = repositories;
        }
    }

    /// Replaces the Marketplace items the next load serves.
    pub fn set_marketplace(&self, items: Vec<MarketplaceItem>) {
        if let Ok(mut slot) = self.marketplace.lock() {
            *slot = items;
        }
    }

    /// Sets the `prepare_extension_install` outcome for `source`.
    pub fn set_prepare_result(
        &self,
        source: &InstallOrigin,
        result: Result<InstallPreview, String>,
    ) {
        if let Ok(mut slot) = self.prepare_results.lock() {
            slot.insert(source_key(source), result.map(FakePrepareOutcome::Ready));
        }
    }

    /// Whether a replacement is staged for `id`.
    #[must_use]
    pub fn has_pending_replace(&self, id: &ExtensionId) -> bool {
        self.pending_replaces.lock().is_ok_and(|pending| {
            pending
                .get(id)
                .is_some_and(|stage| stage.lease.strong_count() > 0)
        })
    }

    /// Sets a `NeedsReplace` outcome for `source`.
    pub fn set_prepare_replace(
        &self,
        source: &InstallOrigin,
        preview: InstallPreview,
        installed_origin: impl Into<String>,
    ) {
        if let Ok(mut slot) = self.prepare_results.lock() {
            slot.insert(
                source_key(source),
                Ok(FakePrepareOutcome::NeedsReplace {
                    preview,
                    installed_origin: installed_origin.into(),
                }),
            );
        }
    }
}

fn source_key(source: &InstallOrigin) -> String {
    match source {
        InstallOrigin::RepositoryEntry { repository, id } => format!("entry:{repository}::{id}"),
        InstallOrigin::ManifestUrl(url) => format!("url:{url}"),
    }
}

fn engine_source_key(source: &InstallSource) -> String {
    match source {
        InstallSource::Entry { repository, id } => format!("entry:{repository}::{id}"),
        InstallSource::ManifestUrl(url) => format!("url:{url}"),
        _ => String::new(),
    }
}

fn to_prepared_install(preview: &InstallPreview, repository: Option<String>) -> PreparedInstall {
    let settings = preview
        .settings
        .iter()
        .map(|field| SettingField {
            key: field.key.clone(),
            label: field.label.clone(),
            description: None,
            required: field.required,
            kind: if field.secret {
                SettingKind::Secret
            } else {
                SettingKind::Text { default: None }
            },
        })
        .collect();
    let summary = InstallSummary::for_test(
        preview.id.clone(),
        preview.name.clone(),
        preview.version.clone(),
        preview.author.clone(),
        preview.origin_url.clone(),
        preview.kind.clone(),
        preview.runtime.clone(),
        preview.hosts.clone(),
        settings,
    );
    PreparedInstall::for_test(summary, "{}".to_owned(), repository)
}

struct FakeScratchReport(Option<tokio::sync::oneshot::Sender<engine::ScratchReport>>);

impl Drop for FakeScratchReport {
    fn drop(&mut self) {
        if let Some(report) = self.0.take() {
            let _ = report.send(engine::ScratchReport::new(
                Err(extensions::ExtensionError::Cancelled),
                Vec::new(),
                Vec::new(),
                31,
                5,
                None,
                0,
                false,
                Vec::new(),
                None,
                Vec::new(),
            ));
        }
    }
}

impl EngineServices for ExtensionServices {
    fn search_releases(
        &self,
        _keyword: String,
        _refresh: bool,
    ) -> BoxFuture<Result<search::SearchOutcome, search::Error>> {
        let failures = self
            .release_lane_failure
            .clone()
            .map(|id| search::LaneFailure {
                indexer: search::Indexer::Extension {
                    id: id.clone(),
                    name: Arc::from("Test provider"),
                },
                error: search::Error::Provider {
                    id,
                    message: "provider did not reply".to_owned(),
                },
            });
        Box::pin(async move {
            Ok(search::SearchOutcome {
                torrents: Vec::new(),
                failures: failures.into_iter().collect(),
            })
        })
    }

    fn detail(&self, _anilist_id: u32) -> BoxFuture<Result<Load<MediaDetail>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_media(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<Option<MediaId>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn local_entry(&self, _media: MediaId) -> BoxFuture<Result<Option<ListEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn save_entry(&self, _entry: &ListEntry) -> BoxFuture<Result<ListEntry, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn mint(
        &self,
        _kind: MediaKind,
        _ids: &[ExternalId],
    ) -> BoxFuture<Result<MediaId, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn home(&self) -> BoxFuture<Result<Load<HomeLoad>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn collection(&self, _kind: MediaKind) -> BoxFuture<Result<Vec<ListedEntry>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn missed_sequels(
        &self,
        _kind: MediaKind,
    ) -> BoxFuture<Result<Vec<metadata::MediaSummary>, EngineError>> {
        Box::pin(std::future::pending())
    }

    fn installed_extensions(&self) -> BoxFuture<Result<Vec<EngineExtensionSummary>, EngineError>> {
        let installed = self
            .installed
            .lock()
            .map_or_else(|_| Vec::new(), |installed| installed.clone());
        let gate = self
            .installed_gate
            .lock()
            .ok()
            .and_then(|mut gate| gate.take());
        let fails = self
            .installed_fails
            .load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if let Some(gate) = gate {
                let _ = gate.recv_async().await;
            }
            if fails {
                return Err(EngineError::ActivePlatform("installed failed".to_owned()));
            }
            Ok(installed
                .into_iter()
                .map(|row| {
                    let mut summary =
                        EngineExtensionSummary::new(row.id, row.name, row.version, row.runtime);
                    summary.enabled = row.enabled;
                    summary.health = row.health;
                    summary.traceback = row.traceback;
                    summary.needs_configuration = row.needs_configuration;
                    summary.removed_origin = row.removed_origin;
                    summary.origin_url = row.origin_url;
                    summary.missing_settings = row.missing_settings;
                    summary.author = row.author;
                    summary.license = row.license;
                    summary.extension_type = row.extension_type;
                    summary.declared_hosts = row.declared_hosts;
                    summary.rollback_version = row.rollback_version;
                    summary
                })
                .collect())
        })
    }

    fn extension_update_offers(
        &self,
    ) -> BoxFuture<Result<Vec<(ExtensionId, String)>, EngineError>> {
        let offers = self
            .offers
            .lock()
            .map_or_else(|_| Vec::new(), |offers| offers.clone());
        Box::pin(async move { Ok(offers) })
    }

    fn enable_extension(&self, id: ExtensionId) -> BoxFuture<Result<(), EngineError>> {
        self.record(ExtensionCommand::Enable, &id);
        if let Ok(mut installed) = self.installed.lock()
            && let Some(row) = installed.iter_mut().find(|row| row.id == id)
        {
            row.enabled = true;
        }
        Box::pin(async { Ok(()) })
    }

    fn disable_extension(&self, id: ExtensionId) -> BoxFuture<Result<(), EngineError>> {
        let services = self.clone();
        let gate = self
            .disable_gate
            .lock()
            .ok()
            .and_then(|mut gate| gate.take());
        Box::pin(async move {
            services.record(ExtensionCommand::Disable, &id);
            if let Some(gate) = gate {
                let _ = gate.recv_async().await;
            }
            if let Ok(mut installed) = services.installed.lock()
                && let Some(row) = installed.iter_mut().find(|row| row.id == id)
            {
                row.enabled = false;
            }
            Ok(())
        })
    }

    fn reenable_extension(&self, id: ExtensionId) -> BoxFuture<Result<(), EngineError>> {
        self.record(ExtensionCommand::Reenable, &id);
        if let Ok(mut installed) = self.installed.lock()
            && let Some(row) = installed.iter_mut().find(|row| row.id == id)
        {
            row.enabled = true;
            row.health = domain::ExtensionHealth::Healthy;
        }
        Box::pin(async { Ok(()) })
    }

    fn clear_extension_error(&self, id: ExtensionId) -> BoxFuture<Result<(), EngineError>> {
        self.record(ExtensionCommand::ClearError, &id);
        Box::pin(async { Ok(()) })
    }

    fn uninstall_extension(&self, id: ExtensionId) -> BoxFuture<Result<(), EngineError>> {
        self.record(ExtensionCommand::Uninstall, &id);
        if let Ok(mut installed) = self.installed.lock() {
            installed.retain(|row| row.id != id);
        }
        Box::pin(async { Ok(()) })
    }

    fn extension_package_json(
        &self,
        id: ExtensionId,
    ) -> BoxFuture<Result<Option<String>, EngineError>> {
        let json = self
            .playground_packages
            .lock()
            .ok()
            .and_then(|packages| packages.get(&id).cloned());
        Box::pin(async move { Ok(json) })
    }

    fn run_scratch_with_report(
        &self,
        input: engine::ScratchInput,
        logs: flume::Sender<extensions::LogLine>,
        report: tokio::sync::oneshot::Sender<engine::ScratchReport>,
    ) -> BoxFuture<Result<(), engine::ScratchError>> {
        let gate = self
            .playground_gate
            .lock()
            .ok()
            .and_then(|mut gate| gate.take());
        if let Ok(mut requests) = self.playground_requests.lock() {
            requests.push(input.clone());
        }
        let mut report = FakeScratchReport(Some(report));
        Box::pin(async move {
            let lines = vec![
                extensions::LogLine::new(extensions::LogLevel::Debug, "live debug"),
                extensions::LogLine::new(extensions::LogLevel::Info, "live info"),
                extensions::LogLine::new(extensions::LogLevel::Warn, "live warning"),
                extensions::LogLine::new(extensions::LogLevel::Error, "live error"),
            ];
            for line in &lines {
                let _ = logs.send(line.clone());
            }
            if let Some(gate) = gate {
                let _ = gate.recv_async().await;
            }
            let failed = input.request.keyword == "crash";
            let mut trace = extensions::HttpTrace::new("tracker.example", "/releases");
            trace.status = Some(200);
            trace.duration_ms = 19;
            trace.response_bytes = 512;
            let name = format!("{} from {}", input.request.keyword, input.manifest.name);
            let Some(report) = report.0.take() else {
                return Ok(());
            };
            let _ = report.send(engine::ScratchReport::new(
                if failed {
                    Err(extensions::ExtensionError::Runtime {
                        message: "provider failed".to_owned(),
                        traceback: "search at scratch.luau:4".to_owned(),
                    })
                } else {
                    Ok(vec![search::Torrent::new(
                        search::Indexer::Extension {
                            id: input.manifest.id,
                            name: Arc::from("Scratch"),
                        },
                        "0123456789abcdef0123456789abcdef01234567",
                        name,
                    )])
                },
                if failed {
                    vec![]
                } else {
                    vec![extensions::ProviderTorrent {
                        name: Some("Decoded provider row".to_owned()),
                        ..extensions::ProviderTorrent::default()
                    }]
                },
                vec![extensions::ResultIssue::new(
                    2,
                    None,
                    "missing infohash".to_owned(),
                )],
                10_050,
                22,
                Some(10_240),
                1,
                true,
                lines,
                failed.then(|| "search at scratch.luau:4".to_owned()),
                vec![trace],
            ));
            Ok(())
        })
    }

    fn incoming_search_media(
        &self,
        query: String,
    ) -> BoxFuture<Result<Vec<engine::MatchCandidate>, EngineError>> {
        let mut entry = engine::MatchCandidate::new("Frieren");
        entry.aliases.push("Sousou no Frieren".to_owned());
        entry.external_ids.push(ExternalId::AniList(123));
        Box::pin(async move { Ok((query == "Frieren").then_some(entry).into_iter().collect()) })
    }

    fn episode_metadata(
        &self,
        anilist_id: u32,
    ) -> BoxFuture<Result<Option<metadata::Media>, EngineError>> {
        Box::pin(async move {
            Ok((anilist_id == 123).then(|| {
                let mut episode = metadata::Episode::default();
                "2".clone_into(&mut episode.key);
                episode.anidb_eid = Some(8);
                metadata::Media {
                    mappings: Some(metadata::Mappings {
                        anidb_id: Some(17_645),
                        ..metadata::Mappings::default()
                    }),
                    episodes: [(episode.key.clone(), episode)].into(),
                    ..metadata::Media::default()
                }
            }))
        })
    }

    fn extension_settings(
        &self,
        id: ExtensionId,
    ) -> BoxFuture<Result<Option<extensions::SettingsView>, EngineError>> {
        let settings = self
            .settings
            .lock()
            .ok()
            .and_then(|settings| settings.get(&id).cloned());
        Box::pin(async move { Ok(settings.map(crate::extensions_store::to_engine_settings)) })
    }

    fn save_extension_settings(
        &self,
        id: ExtensionId,
        changes: Vec<(String, extensions::SettingChange)>,
    ) -> BoxFuture<Result<(), EngineError>> {
        let gate = self
            .settings_write_gate
            .lock()
            .ok()
            .and_then(|mut gate| gate.take());
        self.settings_writes_started.fetch_add(1, Ordering::SeqCst);
        let saved = Arc::clone(&self.saved);
        Box::pin(async move {
            if let Some(gate) = gate {
                let _ = gate.recv_async().await;
            }
            if let Ok(mut saved) = saved.lock() {
                saved.push((id, changes));
            }
            Ok(())
        })
    }

    fn add_extension_lan_host(
        &self,
        id: ExtensionId,
        host: String,
    ) -> BoxFuture<Result<(), EngineError>> {
        let services = self.clone();
        Box::pin(async move {
            if let Ok(mut lan) = services.lan.lock() {
                lan.push((id, host, true));
            }
            Ok(())
        })
    }

    fn remove_extension_lan_host(
        &self,
        id: ExtensionId,
        host: String,
    ) -> BoxFuture<Result<(), EngineError>> {
        let services = self.clone();
        Box::pin(async move {
            if let Ok(mut lan) = services.lan.lock() {
                lan.push((id, host, false));
            }
            Ok(())
        })
    }

    fn repositories(&self) -> BoxFuture<Result<Vec<RepositorySummary>, EngineError>> {
        let repos = self
            .repositories
            .lock()
            .map_or_else(|_| Vec::new(), |repos| repos.clone());
        Box::pin(async move {
            Ok(repos
                .into_iter()
                .map(|repo| {
                    RepositorySummary::for_test(
                        repo.url,
                        repo.name,
                        if repo.hidden {
                            Visibility::Hidden
                        } else {
                            Visibility::Shown
                        },
                        repo.refreshed_at,
                        repo.error,
                        repo.entries,
                    )
                })
                .collect())
        })
    }

    fn add_repository(&self, url: String) -> BoxFuture<Result<RepositorySummary, EngineError>> {
        self.record_repo(RepositoryCommand::Add(url.clone()));
        let normalized = match normalize_https_url(&url) {
            Ok(url) => url,
            Err(error) => return Box::pin(async move { Err(error.into()) }),
        };
        if let Ok(mut repos) = self.repositories.lock() {
            if repos.iter().any(|repo| repo.url == normalized) {
                return Box::pin(async move { Err(RepositoryError::Duplicate(normalized).into()) });
            }
            let summary = RepositoryInfo::new(normalized.clone(), Some(normalized))
                .with_refreshed_at(Some(SystemTime::now()));
            repos.push(summary.clone());
            return Box::pin(async move {
                Ok(RepositorySummary::for_test(
                    summary.url,
                    summary.name,
                    if summary.hidden {
                        Visibility::Hidden
                    } else {
                        Visibility::Shown
                    },
                    summary.refreshed_at,
                    summary.error,
                    summary.entries,
                ))
            });
        }
        Box::pin(async move { Err(RepositoryError::Package("lock poisoned".to_owned()).into()) })
    }

    fn remove_repository(&self, url: String) -> BoxFuture<Result<(), EngineError>> {
        self.record_repo(RepositoryCommand::Remove(url.clone()));
        if let Ok(mut repos) = self.repositories.lock() {
            repos.retain(|repo| repo.url != url);
        }
        if let Ok(mut items) = self.marketplace.lock() {
            items.retain(|item| item.repository != url);
        }
        if let Ok(mut installed) = self.installed.lock() {
            for row in installed.iter_mut() {
                if row.origin_url == url {
                    row.removed_origin = Some(url.clone());
                }
            }
        }
        Box::pin(async { Ok(()) })
    }

    fn set_repository_visibility(
        &self,
        url: String,
        visibility: Visibility,
    ) -> BoxFuture<Result<(), EngineError>> {
        let shown = matches!(visibility, Visibility::Shown);
        self.record_repo(RepositoryCommand::SetVisibility(url.clone(), shown));
        if let Ok(mut repos) = self.repositories.lock()
            && let Some(repo) = repos.iter_mut().find(|repo| repo.url == url)
        {
            repo.hidden = !shown;
        }
        Box::pin(async { Ok(()) })
    }

    fn refresh_repository(&self, url: String) -> BoxFuture<Result<RepositorySummary, EngineError>> {
        self.record_repo(RepositoryCommand::Refresh(url.clone()));
        let error = self
            .repository_refresh_errors
            .lock()
            .ok()
            .and_then(|errors| errors.get(&url).cloned());
        if let Some(reason) = error {
            return Box::pin(async move { Err(RepositoryError::Fetch { url, reason }.into()) });
        }
        let found = self.repositories.lock().ok().and_then(|mut repos| {
            let repo = repos.iter_mut().find(|repo| repo.url == url)?;
            if repo.error.is_none() {
                repo.refreshed_at = Some(SystemTime::now());
            }
            Some(repo.clone())
        });
        Box::pin(async move {
            match found {
                Some(repo) => Ok(RepositorySummary::for_test(
                    repo.url,
                    repo.name,
                    if repo.hidden {
                        Visibility::Hidden
                    } else {
                        Visibility::Shown
                    },
                    repo.refreshed_at,
                    repo.error,
                    repo.entries,
                )),
                None => Err(RepositoryError::UnknownRepository(url).into()),
            }
        })
    }

    fn marketplace(&self) -> BoxFuture<Result<Vec<MarketplaceEntry>, EngineError>> {
        let hidden: Vec<String> = self.repositories.lock().map_or_else(
            |_| Vec::new(),
            |repos| {
                repos
                    .iter()
                    .filter(|repo| repo.hidden)
                    .map(|repo| repo.url.clone())
                    .collect()
            },
        );
        let items = self
            .marketplace
            .lock()
            .map_or_else(|_| Vec::new(), |items| items.clone());
        Box::pin(async move {
            Ok(items
                .into_iter()
                .filter(|item| !hidden.contains(&item.repository))
                .map(|item| {
                    let state = match item.state {
                        MarketplaceItemState::Installable => EntryState::Installable,
                        MarketplaceItemState::Installed { version } => {
                            EntryState::Installed { version }
                        }
                        MarketplaceItemState::UpdateAvailable { installed } => {
                            EntryState::UpdateAvailable { installed }
                        }
                        MarketplaceItemState::OtherOrigin { origin } => {
                            EntryState::OtherOrigin { origin }
                        }
                        MarketplaceItemState::Incompatible { reason } => {
                            EntryState::Unavailable(EntryProblem::Incompatible(reason))
                        }
                        MarketplaceItemState::Invalid { reason } => {
                            EntryState::Unavailable(EntryProblem::Invalid(reason))
                        }
                    };
                    MarketplaceEntry::for_test(
                        item.repository,
                        item.repository_name,
                        item.id,
                        item.name,
                        item.version,
                        item.author,
                        item.description,
                        item.runtime,
                        state,
                        item.stale,
                    )
                })
                .collect())
        })
    }

    fn prepare_extension_install(
        &self,
        source: InstallSource,
    ) -> BoxFuture<Result<InstallOutcome, EngineError>> {
        let key = engine_source_key(&source);
        if let Ok(results) = self.prepare_results.lock()
            && let Some(outcome) = results.get(&key).cloned()
        {
            let repo = match &source {
                InstallSource::Entry { repository, .. } => Some(repository.clone()),
                _ => None,
            };
            return Box::pin(async move {
                match outcome {
                    Ok(FakePrepareOutcome::Ready(preview)) => {
                        Ok(InstallOutcome::Ready(to_prepared_install(&preview, repo)))
                    }
                    Ok(FakePrepareOutcome::NeedsReplace {
                        preview,
                        installed_origin,
                    }) => Ok(InstallOutcome::NeedsReplace {
                        prepared: to_prepared_install(&preview, repo),
                        installed_origin,
                    }),
                    Err(message) => Err(RepositoryError::Package(message).into()),
                }
            });
        }
        match source {
            InstallSource::Entry { repository, id } => {
                let item = self.marketplace.lock().ok().and_then(|items| {
                    items
                        .iter()
                        .find(|item| {
                            item.repository == repository && item.id.as_deref() == Some(id.as_str())
                        })
                        .cloned()
                });
                let installed_origin = self.installed.lock().ok().and_then(|rows| {
                    rows.iter()
                        .find(|row| row.id.as_str() == id)
                        .map(|row| row.origin_url.clone())
                });
                Box::pin(async move {
                    let Some(item) = item else {
                        return Err(RepositoryError::UnknownEntry { repository, id }.into());
                    };
                    let preview = InstallPreview::new(
                        ExtensionId::new(id),
                        item.name.unwrap_or_else(|| "Extension".to_owned()),
                        item.version.unwrap_or_else(|| "1.0.0".to_owned()),
                        item.author.unwrap_or_else(|| "unknown".to_owned()),
                        repository.clone(),
                        item.repository_name,
                        "torrent-provider",
                        item.runtime.unwrap_or_else(|| "luau".to_owned()),
                        Vec::new(),
                        Vec::new(),
                    );
                    let prepared = to_prepared_install(&preview, Some(repository.clone()));
                    match installed_origin {
                        Some(origin) if origin == repository => {
                            Err(RepositoryError::AlreadyInstalled(preview.id).into())
                        }
                        Some(origin) => Ok(InstallOutcome::NeedsReplace {
                            prepared,
                            installed_origin: origin,
                        }),
                        None => Ok(InstallOutcome::Ready(prepared)),
                    }
                })
            }
            InstallSource::ManifestUrl(url) => {
                if let Err(error) = normalize_https_url(&url) {
                    return Box::pin(async move { Err(error.into()) });
                }
                Box::pin(async move {
                    Err(RepositoryError::Fetch {
                        url,
                        reason: "no test fixture registered for URL".to_owned(),
                    }
                    .into())
                })
            }
            _ => Box::pin(async {
                Err(RepositoryError::Package("unsupported install source".to_owned()).into())
            }),
        }
    }

    fn install_extension(&self, prepared: PreparedInstall) -> BoxFuture<Result<(), EngineError>> {
        let gate = self
            .install_gate
            .lock()
            .ok()
            .and_then(|mut gate| gate.take());
        let services = self.clone();
        Box::pin(async move {
            let summary = prepared.summary;
            services.record(ExtensionCommand::Install, &summary.id);
            if let Some(gate) = gate {
                let _ = gate.recv_async().await;
            }
            let missing: Vec<String> = summary
                .settings
                .iter()
                .filter(|field| field.required)
                .map(|field| field.label.clone())
                .collect();
            let mut row = crate::ExtensionSummary::new(
                summary.id.clone(),
                summary.name.clone(),
                summary.version.clone(),
                summary.runtime.clone(),
            );
            row.origin_url.clone_from(&summary.origin_url);
            row.needs_configuration = !missing.is_empty();
            row.missing_settings = missing;
            if let Ok(mut installed) = services.installed.lock() {
                installed.retain(|existing| existing.id != row.id);
                installed.push(row);
            }
            if let Ok(mut items) = services.marketplace.lock() {
                for item in items.iter_mut() {
                    if item.id.as_deref() == Some(summary.id.as_str())
                        && item.repository == summary.origin_url
                    {
                        item.state = MarketplaceItemState::Installed {
                            version: summary.version.clone(),
                        };
                    }
                }
            }
            Ok(())
        })
    }

    fn check_extension_updates(&self) -> BoxFuture<Result<Vec<UpdateCheck>, EngineError>> {
        self.check_updates_calls.fetch_add(1, Ordering::Relaxed);
        let checks = self
            .update_checks
            .lock()
            .map_or_else(|_| Vec::new(), |c| c.clone());
        if let Ok(mut offers) = self.offers.lock() {
            for (id, _, state) in &checks {
                match state {
                    FakeUpdateState::Offered(version) => {
                        offers.retain(|(existing, _)| existing != id);
                        offers.push((id.clone(), version.clone()));
                    }
                    FakeUpdateState::Incompatible { .. } => {
                        offers.retain(|(existing, _)| existing != id);
                    }
                }
            }
        }
        Box::pin(async move {
            Ok(checks
                .into_iter()
                .map(|(id, installed, state)| {
                    let state = match state {
                        FakeUpdateState::Offered(version) => UpdateState::Offered { version },
                        FakeUpdateState::Incompatible { version, reason } => {
                            UpdateState::Incompatible { version, reason }
                        }
                    };
                    UpdateCheck::for_test(id, installed, state)
                })
                .collect())
        })
    }

    fn review_extension_update(
        &self,
        id: ExtensionId,
    ) -> BoxFuture<Result<UpdateReview, EngineError>> {
        let configured = self
            .reviews
            .lock()
            .ok()
            .and_then(|reviews| reviews.get(&id).cloned());
        let offer_version = self.offers.lock().ok().and_then(|offers| {
            offers
                .iter()
                .find(|(existing, _)| existing == &id)
                .map(|(_, version)| version.clone())
        });
        let installed_row = self
            .installed
            .lock()
            .ok()
            .and_then(|rows| rows.iter().find(|row| row.id == id).cloned());
        Box::pin(async move {
            match configured {
                Some(Ok(view)) => Ok(review_to_engine(&view)),
                Some(Err(reason)) => Err(UpdateError::Package(reason).into()),
                None => {
                    let Some(row) = installed_row else {
                        return Err(UpdateError::NoOffer(id).into());
                    };
                    let Some(to_version) = offer_version else {
                        return Err(UpdateError::NoOffer(id).into());
                    };
                    let mut review = UpdateReview::for_test(&id, row.name, row.version, to_version);
                    review.runtime = row.runtime;
                    review.origin_url = row.origin_url;
                    Ok(review)
                }
            }
        })
    }

    fn apply_extension_update(
        &self,
        id: ExtensionId,
        candidate: ReviewedCandidate,
    ) -> BoxFuture<Result<(), EngineError>> {
        let services = self.clone();
        Box::pin(async move {
            let review =
                if candidate.is_replacement() {
                    services.pending_replaces.lock().ok().and_then(|pending| {
                        let stage = pending.get(&id)?;
                        (stage.lease.strong_count() > 0).then(|| stage.review.clone())
                    })
                } else {
                    services.reviews.lock().ok().and_then(|reviews| {
                        reviews.get(&id).and_then(|res| res.as_ref().ok()).cloned()
                    })
                };
            let offered_version = services.offers.lock().ok().and_then(|offers| {
                offers
                    .iter()
                    .find(|(existing, _)| existing == &id)
                    .map(|(_, v)| v.clone())
            });
            let current = if candidate.is_replacement() {
                review.as_ref().map(|review| review.to_version.as_str())
            } else {
                offered_version.as_deref()
            };
            if current != Some(candidate.version()) {
                return Err(UpdateError::OfferChanged(id).into());
            }
            let gate = services
                .apply_gate
                .lock()
                .ok()
                .and_then(|mut gate| gate.take());
            services.record(ExtensionCommand::ApplyUpdate, &id);
            if let Some(gate) = gate {
                let _ = gate.recv_async().await;
            }
            if let Ok(mut offers) = services.offers.lock() {
                offers.retain(|(existing, _)| existing != &id);
            }
            if let Ok(mut pending) = services.pending_replaces.lock() {
                pending.remove(&id);
            }
            let next_version = review
                .as_ref()
                .map(|r| r.to_version.clone())
                .or(offered_version);
            if let Some(next_version) = &next_version {
                if let Ok(mut installed) = services.installed.lock()
                    && let Some(row) = installed.iter_mut().find(|row| row.id == id)
                {
                    row.rollback_version = Some(row.version.clone());
                    row.version.clone_from(next_version);
                    if let Some(rev) = &review {
                        if !rev.origin_url.is_empty() {
                            row.origin_url.clone_from(&rev.origin_url);
                            row.removed_origin = None;
                        }
                        if !rev.settings.added_required.is_empty() {
                            row.needs_configuration = true;
                            for key in &rev.settings.added_required {
                                if !row.missing_settings.contains(key) {
                                    row.missing_settings.push(key.clone());
                                }
                            }
                        }
                    }
                }
                if let Ok(mut items) = services.marketplace.lock() {
                    for item in items.iter_mut() {
                        if item.id.as_deref() == Some(id.as_str()) {
                            item.state = MarketplaceItemState::Installed {
                                version: next_version.clone(),
                            };
                        }
                    }
                }
            }
            Ok(())
        })
    }

    fn skip_extension_update(
        &self,
        id: ExtensionId,
        candidate: ReviewedCandidate,
    ) -> BoxFuture<Result<(), EngineError>> {
        let current = self.offers.lock().ok().and_then(|offers| {
            offers
                .iter()
                .find(|(existing, _)| *existing == id)
                .map(|(_, v)| v.clone())
        });
        if current.as_deref() != Some(candidate.version()) || candidate.is_replacement() {
            return Box::pin(async move { Err(UpdateError::OfferChanged(id).into()) });
        }
        self.record(ExtensionCommand::SkipUpdate, &id);
        if let Ok(mut offers) = self.offers.lock() {
            offers.retain(|(existing, _)| existing != &id);
        }
        Box::pin(async { Ok(()) })
    }

    fn rollback_extension(
        &self,
        id: ExtensionId,
        expected_version: String,
    ) -> BoxFuture<Result<(), EngineError>> {
        let services = self.clone();
        Box::pin(async move {
            let mut installed = services
                .installed
                .lock()
                .map_err(|error| UpdateError::Package(error.to_string()))?;
            let row = installed
                .iter_mut()
                .find(|row| row.id == id)
                .ok_or_else(|| UpdateError::NoRollback(id.clone()))?;
            let prev = row
                .rollback_version
                .as_deref()
                .ok_or_else(|| UpdateError::NoRollback(id.clone()))?;
            if prev != expected_version {
                return Err(UpdateError::RollbackChanged(id).into());
            }
            row.version = expected_version;
            row.rollback_version = None;
            services.record(ExtensionCommand::Rollback, &id);
            Ok(())
        })
    }

    fn replace_extension(
        &self,
        prepared: PreparedInstall,
    ) -> BoxFuture<Result<UpdateReview, EngineError>> {
        let summary = prepared.summary;
        let id = summary.id.clone();
        let configured = self
            .reviews
            .lock()
            .ok()
            .and_then(|reviews| reviews.get(&id).and_then(|res| res.as_ref().ok()).cloned());
        let installed_row = self
            .installed
            .lock()
            .ok()
            .and_then(|rows| rows.iter().find(|row| row.id == id).cloned());
        let view = configured.unwrap_or_else(|| {
            let (from_version, old_origin) = installed_row.map_or_else(
                || ("0.0.0".to_owned(), String::new()),
                |row| (row.version, row.origin_url),
            );
            UpdateReviewView::new(id.clone(), summary.name, from_version, summary.version)
                .with_origin(summary.origin_url.clone(), None)
                .with_runtime(summary.runtime)
                .with_origin_change(Some((old_origin, summary.origin_url)))
        });
        let mut engine_review = review_to_engine(&view);
        let lease = engine_review.candidate.stage_for_test();
        if let Ok(mut pending) = self.pending_replaces.lock() {
            pending.insert(
                id,
                FakeReplacement {
                    review: view,
                    lease,
                },
            );
        }
        Box::pin(async move { Ok(engine_review) })
    }
}

/// A release-list fixture for episode 1 of a catalog entry.
#[must_use]
pub fn release_list_context() -> crate::release_list::ReleaseListContext {
    crate::release_list::ReleaseListContext {
        media: MediaId::new(1),
        anilist_id: 1,
        episode: 1,
        episode_title: None,
        season: 1,
        absolute_episode: None,
        search: search::SearchRequest::new(vec!["Frieren".to_owned()], 1, 1),
        target: search::EpisodeTarget::new(1, 1),
        availability: search::Availability::default(),
        media_title: "Frieren".to_owned(),
        poster: None,
        profile: settings::AutoSelectProfile::default(),
        profiles: Vec::new(),
        prefill_query: "Frieren".to_owned(),
        failure_reason: None,
    }
}


fn review_to_engine(view: &UpdateReviewView) -> UpdateReview {
    let mut review = UpdateReview::for_test(
        &view.id,
        view.name.clone(),
        view.from_version.clone(),
        view.to_version.clone(),
    );
    review.api_version = view.api_version;
    review.runtime.clone_from(&view.runtime);
    review.origin_url.clone_from(&view.origin_url);
    review.repository.clone_from(&view.repository);
    review.notes.clone_from(&view.notes);
    review.origin_change.clone_from(&view.origin_change);
    review.hosts.added.clone_from(&view.hosts.added);
    review.hosts.widened.clone_from(&view.hosts.widened);
    review.hosts.removed.clone_from(&view.hosts.removed);
    review
        .settings
        .added_required
        .clone_from(&view.settings.added_required);
    review.settings.removed.clone_from(&view.settings.removed);
    review.settings.retyped.clone_from(&view.settings.retyped);
    review
        .settings
        .secrets_cleared
        .clone_from(&view.settings.secrets_cleared);
    review.old_payload.clone_from(&view.old_payload);
    review.new_payload.clone_from(&view.new_payload);
    review.diff = PayloadDiff {
        patch: view.diff.patch.clone(),
        additions: view.diff.additions,
        deletions: view.diff.deletions,
        too_large: view.diff.too_large,
    };
    review
}
/// A release-list fixture for episode 1 of a catalog entry.
#[must_use]
pub fn release_list_context() -> crate::release_list::ReleaseListContext {
    crate::release_list::ReleaseListContext {
        media: MediaId::new(1),
        anilist_id: 1,
        episode: 1,
        episode_title: None,
        season: 1,
        absolute_episode: None,
        search: search::SearchRequest::new(vec!["Frieren".to_owned()], 1, 1),
        target: search::EpisodeTarget::new(1, 1),
        availability: search::Availability::default(),
        media_title: "Frieren".to_owned(),
        poster: None,
        profile: settings::AutoSelectProfile::default(),
        profiles: Vec::new(),
        prefill_query: "Frieren".to_owned(),
        failure_reason: None,
    }
}
