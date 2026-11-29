//! SQLite storage: the pool, embedded migrations and repositories.
//!
//! See ARCHITECTURE §2 and §6, and ADR 0001 for media identity.

mod availability;
mod continuity;
mod error;
mod extension;
mod extension_settings;
mod extension_update;
mod local_file;
mod local_list;
mod media;
mod repository;
mod scan_summary;
mod settings;
mod transfer;

use std::{path::Path, time::Duration};

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous},
};

pub use availability::{AvailabilityIndexer, AvailabilityRecord, AvailabilityRepo};
pub use continuity::{Continuity, ContinuityRepo, ResumePoint};
pub use error::DbError;
pub use extension::{ExtensionRepo, InstalledExtension, NewExtension, StoredHealth};
pub use extension_settings::ExtensionSettingsRepo;
pub use extension_update::{ExtensionUpdateRepo, Rollback};
pub use local_file::{FileFlag, LocalFile, LocalFileRepo};
pub use local_list::LocalListRepo;
pub use media::{LinkConflict, MediaRepo, Minted};
pub use repository::{RepositoryRepo, RepositoryRow, Visibility};
pub use scan_summary::{
    MediaMatchSummary, ScanSummary, ScanSummaryRepo, UnmatchedFile, UnmatchedReason,
};
pub use settings::SettingsRepo;
pub use transfer::TransferRepo;

/// How long a write waits for another connection's lock before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The app database (`<data>/autumn.db`), in WAL mode, migrated on open.
#[derive(Debug, Clone)]
pub struct Db {
    pool: SqlitePool,
}

impl Db {
    /// Opens or creates the database at `path` and applies any pending
    /// migrations.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the file can't be opened, or
    /// [`DbError::Migrate`] when a migration fails.
    pub async fn open(path: &Path) -> Result<Self, DbError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            // NORMAL is durable across app crashes in WAL mode; only an OS
            // crash can lose the last commits.
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT);
        let pool = SqlitePool::connect_with(options).await?;
        sqlx::migrate!().run(&pool).await?;
        Ok(Self { pool })
    }

    /// Persisted availability badge results.
    pub fn availability(&self) -> AvailabilityRepo<'_> {
        AvailabilityRepo::new(&self.pool)
    }

    /// Installed extension packages.
    pub fn extensions(&self) -> ExtensionRepo<'_> {
        ExtensionRepo::new(&self.pool)
    }

    /// Extension repositories and which one each install came from.
    pub fn repositories(&self) -> RepositoryRepo<'_> {
        RepositoryRepo::new(&self.pool)
    }

    /// Extension updates: the rollback slot and the skipped version.
    pub fn extension_updates(&self) -> ExtensionUpdateRepo<'_> {
        ExtensionUpdateRepo::new(&self.pool)
    }

    /// Installed extensions' non-secret settings and LAN host exceptions.
    pub fn extension_settings(&self) -> ExtensionSettingsRepo<'_> {
        ExtensionSettingsRepo::new(&self.pool)
    }

    /// Media identity and cross-references.
    pub fn media(&self) -> MediaRepo<'_> {
        MediaRepo::new(&self.pool)
    }

    /// Resume positions for episodes that are not watched yet.
    pub fn continuity(&self) -> ContinuityRepo<'_> {
        ContinuityRepo::new(&self.pool)
    }

    /// The Local platform's list entries.
    pub fn local_list(&self) -> LocalListRepo<'_> {
        LocalListRepo::new(&self.pool)
    }

    /// Local files found by library scans.
    pub fn local_file(&self) -> LocalFileRepo<'_> {
        LocalFileRepo::new(&self.pool)
    }

    /// Persisted outcomes of library scans.
    pub fn scan_summary(&self) -> ScanSummaryRepo<'_> {
        ScanSummaryRepo::new(&self.pool)
    }

    /// Settings rows, one per settings tab.
    pub fn settings(&self) -> SettingsRepo<'_> {
        SettingsRepo::new(&self.pool)
    }

    /// Resume points for one-shot list transfers.
    pub fn transfer(&self) -> TransferRepo<'_> {
        TransferRepo::new(&self.pool)
    }

    /// SQLite's journal mode for this database, such as `"wal"`.
    ///
    /// # Errors
    ///
    /// [`DbError::Sqlx`] when the query fails.
    pub async fn journal_mode(&self) -> Result<String, DbError> {
        Ok(sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&self.pool)
            .await?)
    }

    /// Waits for open connections to finish and closes them.
    pub async fn close(self) {
        self.pool.close().await;
    }
}
