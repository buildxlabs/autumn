//! Engine fakes for store and screen tests (#58, #61).
//!
//! Screens reach the engine only through ui-state stores, so their test
//! fakes live here with the stores rather than in `ui-screens`.

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use db::{Continuity, LocalFile, ResumePoint, ScanSummary};
use domain::{ExtensionId, ExternalId, ListEntry, MediaId, MediaKind, PlaybackControl};
use engine::{
    BoxFuture, EngineError, EngineServices, ExtensionSummary as EngineExtensionSummary,
    LibraryMediaInfo, ListedEntry, PlayRequest,
};
use metadata::{AiringEpisode, Cached, HomeLoad, Load, MediaDetail};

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

/// An engine fake that serves a canned installed-extension list and update
/// offers (#312); the other calls stay pending. Clones share the canned
/// state, so a test can change it after the store is built.
#[derive(Debug, Clone, Default)]
pub struct ExtensionServices {
    installed: Arc<Mutex<Vec<crate::ExtensionSummary>>>,
    installed_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
    offers: Arc<Mutex<Vec<(ExtensionId, String)>>>,
    calls: Arc<Mutex<Vec<(ExtensionCommand, ExtensionId)>>>,
    disable_gate: Arc<Mutex<Option<flume::Receiver<()>>>>,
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

    /// Every lifecycle command called, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<(ExtensionCommand, ExtensionId)> {
        self.calls.lock().map_or_else(|_| Vec::new(), |c| c.clone())
    }

    /// Records `command` and returns success.
    fn record(&self, command: ExtensionCommand, id: &ExtensionId) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push((command, id.clone()));
        }
    }

    #[cfg(test)]
    /// Holds the next installed snapshot until the sender releases it.
    pub(crate) fn pause_next_installed(&self) -> flume::Sender<()> {
        let (release, gate) = flume::bounded(1);
        if let Ok(mut slot) = self.installed_gate.lock() {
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
