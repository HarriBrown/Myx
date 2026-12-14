//! The library browser's data: sections, rows, sort order, and drill-ins.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RightView {
    /// The library as a view of its own: the Focus layout's stand-in for the
    /// sidebar it has no room for.
    Library,
    NowPlaying,
    Lyrics,
    Queue,
}

impl RightView {
    /// The views ←/→ rotate through when the library has its own panel, or
    /// zen hides it.
    pub(crate) const VIEWS: [RightView; 3] =
        [RightView::NowPlaying, RightView::Lyrics, RightView::Queue];
    /// …and in the Focus layout, where the library is one of the views.
    pub(crate) const WITH_LIBRARY: [RightView; 4] = [
        RightView::Library,
        RightView::NowPlaying,
        RightView::Lyrics,
        RightView::Queue,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            RightView::Library => "Library",
            RightView::NowPlaying => "Now Playing",
            RightView::Lyrics => "Lyrics",
            RightView::Queue => "Queue",
        }
    }

    /// The view `delta` steps along `rotation`, wrapping round.
    pub(crate) fn shift_in(self, rotation: &[RightView], delta: isize) -> RightView {
        let i = rotation.iter().position(|&v| v == self).unwrap_or(0) as isize;
        let n = rotation.len() as isize;
        rotation[(i + delta).rem_euclid(n) as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Section {
    Home,
    Recent,
    Playlists,
    Liked,
    Albums,
    Artists,
    Local,
}

impl Section {
    pub(crate) const ALL: [Section; 7] = [
        Section::Home,
        Section::Liked,
        Section::Playlists,
        Section::Albums,
        Section::Artists,
        Section::Recent,
        Section::Local,
    ];
    pub(crate) const OFFLINE: [Section; 2] = [Section::Local, Section::Playlists];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Section::Home => "Home",
            Section::Recent => "Recent",
            Section::Playlists => "Playlists",
            Section::Liked => "Liked",
            Section::Albums => "Albums",
            Section::Artists => "Artists",
            Section::Local => "Local",
        }
    }
    pub(crate) fn index_in(self, sections: &[Section]) -> usize {
        sections.iter().position(|&s| s == self).unwrap_or(0)
    }
    pub(crate) fn shift_in(self, sections: &[Section], delta: isize) -> Section {
        if sections.is_empty() {
            return self;
        }
        let n = sections.len() as isize;
        let i = (self.index_in(sections) as isize + delta).rem_euclid(n) as usize;
        sections[i]
    }
    #[allow(dead_code)]
    pub(crate) fn index(self) -> usize {
        self.index_in(&Section::ALL)
    }
    #[allow(dead_code)]
    pub(crate) fn shift(self, delta: isize) -> Section {
        self.shift_in(&Section::ALL, delta)
    }
}

/// What kind of thing a library row represents. Replaces the old
/// `is_track` / `is_header` / `is_play` boolean triple — only one of the four
/// states was ever true at a time, but booleans couldn't enforce that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemKind {
    /// A playable track (song / episode).
    Track,
    /// A non-selectable section label (e.g. "Popular", "Albums").
    Header,
    /// A synthetic "▶︎ Play …" row that plays its URI as a context.
    Play,
    /// A navigable context: playlist, album, or artist.
    Context,
}

/// A library entry. Behavior on Enter is driven by the `kind` field:
/// Header = non-selectable label; Track = play as a track list; Play = play this
/// URI as a context; Context = open (drill into) this context.
#[derive(Clone)]
pub(crate) struct LibItem {
    pub(crate) name: String,
    pub(crate) subtitle: String,
    pub(crate) uri: String,
    pub(crate) kind: ItemKind,
    pub(crate) order: u32, // original fetch position (for the "Added" sort)
}

impl LibItem {
    pub(crate) fn track(name: String, subtitle: String, uri: String) -> Self {
        Self {
            name,
            subtitle,
            uri,
            kind: ItemKind::Track,
            order: 0,
        }
    }
    pub(crate) fn ctx(name: String, subtitle: String, uri: String) -> Self {
        Self {
            name,
            subtitle,
            uri,
            kind: ItemKind::Context,
            order: 0,
        }
    }
    pub(crate) fn play(name: String, uri: String) -> Self {
        Self {
            name,
            subtitle: String::new(),
            uri,
            kind: ItemKind::Play,
            order: 0,
        }
    }
    pub(crate) fn header(name: &str) -> Self {
        Self {
            name: name.to_string(),
            subtitle: String::new(),
            uri: String::new(),
            kind: ItemKind::Header,
            order: 0,
        }
    }

    /// Convenience: is this row a playable track?
    pub(crate) fn is_track(&self) -> bool {
        self.kind == ItemKind::Track
    }
    /// Convenience: is this row a non-selectable header?
    pub(crate) fn is_header(&self) -> bool {
        self.kind == ItemKind::Header
    }
    /// Convenience: is this row a synthetic "Play" action?
    pub(crate) fn is_play(&self) -> bool {
        self.kind == ItemKind::Play
    }
}

/// Whether `item` matches an `f` find query: every word of the query appears,
/// in any case and any order, somewhere in the row's title or subtitle (the
/// artist, for a track). Headers and "▶ Play …" rows never match — a found
/// list is just the rows you can pick.
pub(crate) fn find_matches(item: &LibItem, query: &str) -> bool {
    if item.is_header() || item.is_play() {
        return false;
    }
    let hay = format!("{} {}", item.name, item.subtitle).to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| hay.contains(word))
}

/// The rows of `items` to draw, in order: every row, or with a find query only
/// the matches. Indices into `items`, so the selection and what plays are
/// those of the whole list — finding hides rows, it never changes the list.
pub(crate) fn shown_rows(items: &[LibItem], query: Option<&str>) -> Vec<usize> {
    match query {
        None => (0..items.len()).collect(),
        Some(q) => (0..items.len())
            .filter(|&i| find_matches(&items[i], q))
            .collect(),
    }
}

/// Whether row `i` can take the cursor: it exists, isn't a header, and matches
/// the find query if there is one.
pub(crate) fn row_selectable(items: &[LibItem], i: usize, query: Option<&str>) -> bool {
    items
        .get(i)
        .is_some_and(|item| !item.is_header() && query.is_none_or(|q| find_matches(item, q)))
}

/// Sort order for browsable lists.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortMode {
    Added,
    Title,
    Artist,
}

impl SortMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            SortMode::Added => "added",
            SortMode::Title => "title",
            SortMode::Artist => "artist",
        }
    }
    pub(crate) fn next(self) -> SortMode {
        match self {
            SortMode::Added => SortMode::Title,
            SortMode::Title => SortMode::Artist,
            SortMode::Artist => SortMode::Added,
        }
    }
}

/// Sort a list in place, keeping leading play rows and all header rows pinned
/// in position while sorting each group between headers independently.
pub(crate) fn sort_list(items: &mut [LibItem], mode: SortMode) {
    let sort_slice = |slice: &mut [LibItem]| match mode {
        SortMode::Added => slice.sort_by_key(|i| i.order),
        SortMode::Title => slice.sort_by_key(|i| i.name.to_lowercase()),
        SortMode::Artist => slice.sort_by_key(|i| i.subtitle.to_lowercase()),
    };

    let mut i = 0;
    while i < items.len() {
        while i < items.len() && (items[i].is_header() || items[i].is_play()) {
            i += 1;
        }
        let start = i;
        while i < items.len() && !items[i].is_header() && !items[i].is_play() {
            i += 1;
        }
        if start < i {
            sort_slice(&mut items[start..i]);
        }
    }
}

/// A drill-in detail view (artist / album / playlist contents).
pub(crate) struct Detail {
    pub(crate) context_uri: String,
    pub(crate) title: String,
    pub(crate) items: Vec<LibItem>,
    pub(crate) parent_selected: usize,
}

/// Result of activating (Enter on) a library item.
pub(crate) enum Activated {
    None,
    Open(String, String), // drill into a context (uri, name)
    Radio(String),        // start this song's radio (seed uri)
}

#[derive(Default, Clone)]
pub(crate) struct Library {
    pub(crate) home: Vec<LibItem>,
    pub(crate) recent: Vec<LibItem>,
    pub(crate) playlists: Vec<LibItem>,
    pub(crate) spotify_playlists: Vec<LibItem>,
    pub(crate) local_playlists: Vec<LibItem>,
    pub(crate) liked: Vec<LibItem>,
    pub(crate) albums: Vec<LibItem>,
    pub(crate) artists: Vec<LibItem>,
    pub(crate) local: Vec<LibItem>,
    // Sections that have received a delivery since boot / the last refresh.
    // An undelivered section is *loading*, not empty — the UI renders the
    // difference (issue #25). Lives here because `set` is the one delivery
    // point for every section.
    loaded: std::collections::HashSet<Section>,
}

impl Library {
    pub(crate) fn items(&self, s: Section) -> &[LibItem] {
        match s {
            Section::Home => &self.home,
            Section::Recent => &self.recent,
            Section::Playlists => &self.playlists,
            Section::Liked => &self.liked,
            Section::Albums => &self.albums,
            Section::Artists => &self.artists,
            Section::Local => &self.local,
        }
    }
    pub(crate) fn items_mut(&mut self, s: Section) -> &mut Vec<LibItem> {
        match s {
            Section::Home => &mut self.home,
            Section::Recent => &mut self.recent,
            Section::Playlists => &mut self.playlists,
            Section::Liked => &mut self.liked,
            Section::Albums => &mut self.albums,
            Section::Artists => &mut self.artists,
            Section::Local => &mut self.local,
        }
    }
    pub(crate) fn set(&mut self, s: Section, items: Vec<LibItem>) {
        self.loaded.insert(s);
        match s {
            Section::Home => self.home = items,
            Section::Recent => self.recent = items,
            Section::Playlists => {
                self.spotify_playlists = items;
                self.rebuild_playlists(true);
            }
            Section::Liked => self.liked = items,
            Section::Albums => self.albums = items,
            Section::Artists => self.artists = items,
            Section::Local => self.local = items,
        }
    }

    pub(crate) fn apply_local(
        &mut self,
        index: &myx::local::LocalIndex,
        spotify_online: bool,
        sort: SortMode,
    ) {
        let mut local_items = Vec::new();
        if !index.all_tracks.is_empty() {
            local_items.push(LibItem::play(
                "▶︎ Play all local".to_string(),
                myx::local::LOCAL_PLAY_ALL_URI.to_string(),
            ));
        }
        for folder in &index.folders {
            let n = folder.tracks.len();
            let sub = if n == 1 {
                "1 track".to_string()
            } else {
                format!("{n} tracks")
            };
            local_items.push(LibItem::ctx(folder.name.clone(), sub, folder.uri.clone()));
        }
        if !index.root_tracks.is_empty() {
            if !index.folders.is_empty() {
                local_items.push(LibItem::header("Tracks"));
            }
            for t in &index.root_tracks {
                local_items.push(LibItem::track(
                    t.title.clone(),
                    t.subtitle(),
                    t.uri.clone(),
                ));
            }
        }
        for (i, it) in local_items.iter_mut().enumerate() {
            it.order = i as u32;
        }
        sort_list(&mut local_items, sort);
        self.local = local_items;
        self.loaded.insert(Section::Local);

        self.local_playlists = index
            .playlists
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let n = p.tracks.len();
                let sub = if n == 1 {
                    "1 track".to_string()
                } else {
                    format!("{n} tracks")
                };
                let mut item = LibItem::ctx(p.name.clone(), sub, p.uri.clone());
                item.order = i as u32;
                item
            })
            .collect();
        self.rebuild_playlists(spotify_online);
        sort_list(&mut self.playlists, sort);
        if !self.local_playlists.is_empty() || !spotify_online {
            self.loaded.insert(Section::Playlists);
        }
    }

    pub(crate) fn rebuild_playlists(&mut self, spotify_online: bool) {
        let mut merged = Vec::new();
        if !self.local_playlists.is_empty() {
            merged.push(LibItem::header("Local"));
            merged.extend(self.local_playlists.iter().cloned());
        }
        if spotify_online && !self.spotify_playlists.is_empty() {
            merged.push(LibItem::header("Spotify"));
            merged.extend(self.spotify_playlists.iter().cloned());
        }
        self.playlists = merged;
    }

    /// Has this section received a delivery since boot / the last refresh?
    pub(crate) fn is_loaded(&self, s: Section) -> bool {
        self.loaded.contains(&s)
    }

    /// A refresh is starting: Spotify sections are loading again. Existing items
    /// keep rendering; `Local` stays loaded.
    pub(crate) fn reset_loading(&mut self) {
        let had_local = self.loaded.contains(&Section::Local);
        self.loaded.clear();
        if had_local {
            self.loaded.insert(Section::Local);
        }
    }

    /// The fetch gave up (retries exhausted). Mark everything delivered so
    /// empty sections read "(empty)" honestly — the status line carries the
    /// failure message.
    pub(crate) fn mark_all_loaded(&mut self) {
        self.loaded.extend(Section::ALL);
    }
}

#[cfg(test)]
mod loaded_tracking_tests {
    use super::*;

    #[test]
    fn sections_start_unloaded_and_load_on_delivery() {
        let mut lib = Library::default();
        assert!(!lib.is_loaded(Section::Liked));
        lib.set(Section::Liked, Vec::new()); // empty delivery still counts
        assert!(lib.is_loaded(Section::Liked));
        assert!(!lib.is_loaded(Section::Albums)); // others untouched
    }

    #[test]
    fn refresh_resets_and_failure_marks_all() {
        let mut lib = Library::default();
        lib.set(Section::Home, Vec::new());
        lib.reset_loading();
        assert!(!lib.is_loaded(Section::Home));
        lib.mark_all_loaded();
        for s in Section::ALL {
            assert!(lib.is_loaded(s));
        }
    }

    #[test]
    fn sort_list_keeps_local_and_spotify_playlist_groups_separate() {
        let mut items = vec![
            LibItem::header("Local"),
            LibItem::ctx("Zebra".into(), "".into(), "myx:local:m3u:z".into()),
            LibItem::ctx("Alpha".into(), "".into(), "myx:local:m3u:a".into()),
            LibItem::header("Spotify"),
            LibItem::ctx("Night".into(), "".into(), "spotify:playlist:n".into()),
            LibItem::ctx("Chill".into(), "".into(), "spotify:playlist:c".into()),
        ];
        sort_list(&mut items, SortMode::Title);
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Local", "Alpha", "Zebra", "Spotify", "Chill", "Night"]
        );
    }

    #[test]
    fn rebuild_playlists_hides_spotify_header_when_offline() {
        let mut lib = Library {
            local_playlists: vec![LibItem::ctx(
                "Workout".into(),
                "3 tracks".into(),
                "myx:local:m3u:w".into(),
            )],
            spotify_playlists: vec![LibItem::ctx(
                "Daily".into(),
                "you · 50".into(),
                "spotify:playlist:d".into(),
            )],
            ..Default::default()
        };
        lib.rebuild_playlists(false);
        assert_eq!(lib.playlists.len(), 2);
        assert_eq!(lib.playlists[0].name, "Local");
        assert_eq!(lib.playlists[1].name, "Workout");

        lib.rebuild_playlists(true);
        assert_eq!(lib.playlists.len(), 4);
        assert_eq!(lib.playlists[2].name, "Spotify");
        assert_eq!(lib.playlists[3].name, "Daily");
    }
}
