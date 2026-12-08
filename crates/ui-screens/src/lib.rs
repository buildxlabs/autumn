//! One view per route: home, entry, discover, search, settings and the rest.
//!
//! See ARCHITECTURE §2 and §5.

mod batch_suggestions;
mod discover;
mod entry;
mod entry_library;
mod entry_torrent;
mod extensions;
mod home;
mod incoming;
mod library_explorer;
mod lists;
mod lists_source;
mod palette;
mod palette_search;
mod placeholder;
mod release_list;
mod scan_summaries;
mod schedule;
mod search;
mod search_catalog;
mod shell;
mod torrents;

pub use discover::{
    DiscoverLoader, DiscoverStore, DiscoverUpdate, DiscoverView, RealDiscoverCatalog,
};

pub use shell::{
    AppShell, AutoSelectServices, AutoSelectSettings, GeneralServices, GeneralSettings,
    LibraryServices, LibrarySettings, NetworkServices, NetworkSettings, PlaybackServices,
    PlaybackSettings, PlaybackTestError, PlayerOption, PosterCacheAction, RailMode, RailPrefs,
    SYSTEM_ROUTES, TorrentCacheAction, TorrentServices, TorrentSettings,
};
