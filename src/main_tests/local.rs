//! Local library UI, offline navigation, search, and drill-in tests.

#![cfg(feature = "test-support")]

use super::sizes::{chans, test_app};
use crate::*;
use myx::local::{LocalFolder, LocalIndex, LocalPlaylist, LocalTrack};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::path::PathBuf;

fn sample_local_index() -> LocalIndex {
    let t1 = LocalTrack {
        path: PathBuf::from("/music/House/groove.mp3"),
        uri: "myx:local:track:/music/House/groove.mp3".to_string(),
        title: "Midnight Groove".to_string(),
        artist: "DJ Test".to_string(),
        album: "Night".to_string(),
        duration_ms: 180_000,
        folder_name: "House".to_string(),
    };
    let t2 = LocalTrack {
        path: PathBuf::from("/music/loose.flac"),
        uri: "myx:local:track:/music/loose.flac".to_string(),
        title: "Loose Track".to_string(),
        artist: String::new(),
        album: String::new(),
        duration_ms: 120_000,
        folder_name: String::new(),
    };
    let folder = LocalFolder {
        path: PathBuf::from("/music/House"),
        uri: "myx:local:folder:/music/House".to_string(),
        name: "House".to_string(),
        tracks: vec![t1.clone()],
    };
    let playlist = LocalPlaylist {
        path: PathBuf::from("/playlists/Gym.m3u"),
        uri: "myx:local:m3u:/playlists/Gym.m3u".to_string(),
        name: "Gym".to_string(),
        tracks: vec![t1.clone(), t2.clone()],
    };

    let mut idx = LocalIndex::default();
    idx.by_uri.insert(t1.uri.clone(), t1.clone());
    idx.by_uri.insert(t2.uri.clone(), t2.clone());
    idx.folders_by_uri.insert(folder.uri.clone(), 0);
    idx.playlists_by_uri.insert(playlist.uri.clone(), 0);
    idx.all_tracks = vec![t1, t2.clone()];
    idx.root_tracks = vec![t2];
    idx.folders = vec![folder];
    idx.playlists = vec![playlist];
    idx
}

fn local_app(online: bool) -> App {
    let mut app = test_app();
    app.spotify_online = online;
    app.browse.local = sample_local_index();
    app.browse
        .library
        .apply_local(&app.browse.local, online, app.browse.sort);
    app.browse.section = if online { Section::Home } else { Section::Local };
    app.browse.selected = app.first_selectable();
    app
}

#[test]
fn offline_mode_cycles_only_local_and_playlists() {
    let mut app = local_app(false);
    let c = chans();
    assert_eq!(app.browse.section, Section::Local);
    handle_key(&mut app, KeyCode::Char(']'), KeyModifiers::empty(), &c);
    assert_eq!(app.browse.section, Section::Playlists);
    handle_key(&mut app, KeyCode::Char(']'), KeyModifiers::empty(), &c);
    assert_eq!(app.browse.section, Section::Local);
    handle_key(&mut app, KeyCode::Char('['), KeyModifiers::empty(), &c);
    assert_eq!(app.browse.section, Section::Playlists);
}

#[test]
fn enter_drills_into_local_folder_and_esc_pops_back() {
    let mut app = local_app(false);
    let c = chans();
    // Row 0 is "▶︎ Play all local", row 1 is "House" folder.
    handle_key(&mut app, KeyCode::Down, KeyModifiers::empty(), &c);
    handle_key(&mut app, KeyCode::Enter, KeyModifiers::empty(), &c);
    assert_eq!(app.browse.details.len(), 1);
    assert_eq!(app.browse.details[0].title, "House");
    assert_eq!(app.browse.details[0].items.len(), 2); // Play + Midnight Groove
    assert_eq!(app.browse.details[0].items[1].name, "Midnight Groove");

    handle_key(&mut app, KeyCode::Esc, KeyModifiers::empty(), &c);
    assert!(app.browse.details.is_empty());
}

#[test]
fn offline_search_finds_local_songs_only_and_not_playlists() {
    let mut app = local_app(false);
    let c = chans();
    handle_key(&mut app, KeyCode::Char('/'), KeyModifiers::empty(), &c);
    for ch in "gym".chars() {
        handle_key(&mut app, KeyCode::Char(ch), KeyModifiers::empty(), &c);
    }
    handle_key(&mut app, KeyCode::Enter, KeyModifiers::empty(), &c);
    assert!(app.search.searching);
    assert!(!app.search.in_flight);
    // "Gym" is only a playlist name, so local song search should return nothing.
    assert!(app.search.search_results.is_empty());

    // Now search for a song by folder/title ("house groove").
    handle_key(&mut app, KeyCode::Char('/'), KeyModifiers::empty(), &c);
    for ch in "house groove".chars() {
        handle_key(&mut app, KeyCode::Char(ch), KeyModifiers::empty(), &c);
    }
    handle_key(&mut app, KeyCode::Enter, KeyModifiers::empty(), &c);
    assert_eq!(app.search.search_results.len(), 2);
    assert_eq!(app.search.search_results[0].name, "Local Songs");
    assert_eq!(app.search.search_results[1].name, "Midnight Groove");
}

#[test]
fn offline_local_ui_renders_without_panics() {
    let mut app = local_app(false);
    let mut term = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
    let mut out = FrameOut::default();
    term.draw(|f| render(f, &app, &mut out, ArtRepaint::Idle))
        .expect("draw local");
    app.browse.section = Section::Playlists;
    app.browse.selected = app.first_selectable();
    term.draw(|f| render(f, &app, &mut out, ArtRepaint::Idle))
        .expect("draw local playlists");
}

#[test]
fn add_to_spotify_playlist_menu_excludes_local_m3u_and_headers() {
    let mut app = local_app(true);
    app.browse.library.set(
        Section::Playlists,
        vec![LibItem::ctx(
            "Spotify Mix".into(),
            "you · 12".into(),
            "spotify:playlist:abc123".into(),
        )],
    );
    app.view.actions = Some(ActionMenu {
        title: "Track".into(),
        items: vec![ActionItem {
            label: "Add to Playlist…".into(),
            kind: ActionKind::AddToPlaylistMenu {
                track_uri: "spotify:track:xyz".into(),
            },
        }],
        selected: 0,
    });
    let c = chans();
    handle_action_key(&mut app, KeyCode::Enter, &c.detail, &c.astatus);
    let menu = app.view.actions.as_ref().expect("playlist submenu open");
    assert_eq!(menu.items.len(), 1);
    assert_eq!(menu.items[0].label, "Spotify Mix");
}

#[test]
fn spotify_reconnecting_does_not_freeze_local_playback() {
    let mut app = local_app(true);
    app.backend = BackendMode::Local;
    app.playback.now = Some(NowPlaying {
        uri: "myx:local:track:/music/House/groove.mp3".into(),
        title: "Midnight Groove".into(),
        artist: "DJ Test".into(),
        album: "Night".into(),
        duration_ms: 180_000,
        position_ms: 10_000,
        position_at: Instant::now(),
        is_playing: true,
        cover: None,
    });
    let c = chans();
    handle_engine_event(&mut app, EngineEvent::Reconnecting, &c.meta);
    assert!(app.playback.now.as_ref().unwrap().is_playing);
    assert!(!app.transport.resume_after_reconnect);
    handle_engine_event(&mut app, EngineEvent::Reconnected, &c.meta);
    assert!(app.playback.now.as_ref().unwrap().is_playing);
    assert!(!app.transport.resume_after_reconnect);
}

#[test]
fn repeat_key_updates_local_mode_and_search_seq_advances() {
    let mut app = local_app(false);
    app.backend = BackendMode::Local;
    let c = chans();
    assert_eq!(app.active_repeat_mode(), Repeat::Off);
    handle_key(&mut app, KeyCode::Char('R'), KeyModifiers::empty(), &c);
    assert_eq!(app.active_repeat_mode(), Repeat::All);
    handle_key(&mut app, KeyCode::Char('R'), KeyModifiers::empty(), &c);
    assert_eq!(app.active_repeat_mode(), Repeat::One);

    let seq0 = app.search.seq;
    handle_key(&mut app, KeyCode::Char('/'), KeyModifiers::empty(), &c);
    handle_key(&mut app, KeyCode::Char('g'), KeyModifiers::empty(), &c);
    handle_key(&mut app, KeyCode::Enter, KeyModifiers::empty(), &c);
    assert_eq!(app.search.seq, seq0 + 1);
}
