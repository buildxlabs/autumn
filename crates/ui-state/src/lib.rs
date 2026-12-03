//! The Tokio bridge, UI stores, router, actions and the engine event pump.
//!
//! See ARCHITECTURE §2, §4 and §5.

pub mod account;
pub mod actions;
mod badges;
pub mod batch_suggestions;
pub mod bridge;
pub mod entry_library;
pub mod entry_store;
pub mod entry_torrent;
pub mod events;
pub mod extensions_store;
mod playground_store;
pub use playground_store::{
    PlaygroundManifest, PlaygroundMedia, PlaygroundQuery, PlaygroundReport, PlaygroundStore,
    SCRATCH_TEMPLATE,
};
pub mod fetch_status;
pub mod home_store;
mod incoming_store;
pub mod library_explorer;
pub mod library_store;
pub mod lists;
pub mod platform;
pub mod playback_store;
pub mod release_list;
mod route;
mod router;
pub mod scan_summaries;
mod scroll;
pub mod search;
#[cfg(any(test, feature = "test-util"))]
pub mod test_support;
pub mod torrent_store;

pub use ::search::Availability;
pub use account::{AccountCommand, AccountStore};
pub use badges::{BadgeTone, RailBadges};
pub use engine::LibraryMediaInfo;

pub use entry_library::{
    EntryLibraryStore, EpisodeLayout, EpisodeRange, Gesture, LibraryEpisode, LibrarySection,
    aired_episodes, missing_episodes, missing_label,
};
pub use entry_store::{EntryDraft, EntryState, EntryStore};
pub use entry_torrent::{
    EntryTorrentStore, IN_LIBRARY, TorrentEpisode, TorrentRowState, TorrentStage, WATCHED,
};
pub use extensions_store::{
    ExtensionNotice, ExtensionSettingsView, ExtensionSummary, ExtensionsStore, InstallOrigin,
    InstallPreparation, InstallPreview, InstallSettingField, MarketplaceItem, MarketplaceItemState,
    PreparedPackage, RepositoryInfo, RepositoryVisibility, SettingFieldView, SettingKindView,
    SettingValueView,
    ExtensionNotice, ExtensionSummary, ExtensionsStore, HostChanges, InstallOrigin,
    InstallPreparation, InstallPreview, InstallSettingField, MarketplaceItem, MarketplaceItemState,
    PayloadDiffView, PreparedPackage, RepositoryInfo, RepositoryVisibility,
    ReviewedUpdateCandidate, SettingsChanges, UpdateReviewView,
};
pub use incoming_store::{IncomingFile, IncomingReview, IncomingStore, ReviewState};
pub use library_explorer::{ExplorerFilter, ExplorerRow, LibraryExplorerStore};
pub use library_store::{LibraryStore, ScanOutcome, ScanState};
pub use lists::{
    ListCard, ListSort, ListSource, ListSourceError, ListTab, ListsSession, QuickEdit, STATUS_ORDER,
};
pub use platform::{ActiveKind, AniListHandle, GatewayError, GatewayErrorKind, PlatformGateway};
pub use playback_store::{PlaybackError, PlaybackStore};
pub use release_list::ReleaseListStore;
pub use route::{EntryTab, ExtensionsTab, Route, SettingsTab};
pub use router::RouterState;
pub use scan_summaries::{PendingEdit, ScanSummariesStore};
pub use scroll::{ContentLoaded, ScrollRestore};
pub use search::{
    Catalog, CatalogError, MediaPreview, RestoredPage, SearchFilters, SearchFormat, SearchPage,
    SearchSeason, SearchSession, SearchSort, SearchStatus,
};
pub use torrent_store::TorrentStore;
