//! Overview grouping: the sections an album lists in and its sort priority.
//!
//! Split from `machine.rs` (round-3 review) so the state machine file stays under the
//! 800-line cap; [`crate::machine`] re-exports both types.

#![forbid(unsafe_code)]

/// Overview group (`album-filters.ts:32-57`): owned albums in "Ente", outgoing/linked shares
/// in "Shared by you", incoming shares in "Shared with you". `Hidden` (the default-hidden
/// collections, `collection.ts:1282`) is excluded here; archived, system, share-less
/// quickLink and trash never reach this type (see the [`crate::machine::AlbumEntry`]
/// contract).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlbumKind {
    /// `userFavorites` the user has not shared; renders the star badge and sorts first.
    Favourites,
    /// `userFavorites` the user shared out or linked: still favourites in "Ente" and also
    /// listed in "Shared by you" (`reducer.ts:980-1002`).
    SharedFavourites,
    /// A plain owned album or folder.
    Album,
    /// Owned and shared out (`sharedOutgoing`) or linked (`sharedViaLink`).
    SharedByMe,
    /// Owned by someone else (`sharedIncoming`), including a shared favourites collection.
    SharedWithMe,
    /// Grouped with owned albums since there is no sidebar shortcut (`docs/design/albums.md`).
    Uncategorized,
    /// Default-hidden collections: excluded from the overview.
    Hidden,
}

impl AlbumKind {
    /// `userFavorites` in the official summary (owned favourites keep their type when shared,
    /// `reducer.ts:980-1002`).
    pub(crate) fn is_favorites(self) -> bool {
        matches!(self, AlbumKind::Favourites | AlbumKind::SharedFavourites)
    }

    /// Sort precedence (`collection-summary.ts:69-74`): favorites 8, pinned 7, other 0.
    /// A pinned favourite sorts as pinned: the summary assigns `favorites` first, then the
    /// pinned magic-metadata order overwrites it with `pinned`
    /// (`web/apps/photos/src/components/gallery/reducer.ts:1006-1017`).
    pub(crate) fn priority(self, pinned: bool) -> u8 {
        if pinned {
            return 7;
        }
        if self.is_favorites() {
            return 8;
        }
        match self {
            AlbumKind::Favourites | AlbumKind::SharedFavourites => unreachable!("handled above"),
            AlbumKind::Album
            | AlbumKind::SharedByMe
            | AlbumKind::SharedWithMe
            | AlbumKind::Uncategorized
            | AlbumKind::Hidden => 0,
        }
    }

    /// The overview sections this kind renders in; empty when hidden. The "ente" group keeps
    /// shares in both directions (`album-filters.ts:38-44` excludes only system,
    /// uncategorized, quickLink, archived and empty favourites), so shares list twice.
    pub(crate) fn sections(self) -> &'static [Section] {
        match self {
            AlbumKind::Favourites | AlbumKind::Album | AlbumKind::Uncategorized => &[Section::Mine],
            AlbumKind::SharedFavourites => &[Section::Mine, Section::SharedByMe],
            AlbumKind::SharedByMe => &[Section::Mine, Section::SharedByMe],
            AlbumKind::SharedWithMe => &[Section::Mine, Section::SharedWithYou],
            AlbumKind::Hidden => &[],
        }
    }
}

/// Overview section (`AlbumsOverview.tsx:88-93`, `album-filters.ts:14-24`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Mine,
    SharedByMe,
    SharedWithYou,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Mine, Section::SharedByMe, Section::SharedWithYou];
}
