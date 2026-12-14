//! Input while the actions menu overlay is open, plus the clipboard escape
//! hatch its "copy link" entries use.

use crate::*;

/// Handle input while the actions menu is open.
pub(crate) fn handle_action_key(
    app: &mut App,
    code: KeyCode,
    detail_tx: &flume::Sender<(String, String, Vec<LibItem>)>,
    astatus_tx: &flume::Sender<String>,
) {
    match code {
        KeyCode::Esc | KeyCode::Char('a') => {
            app.view.actions = None;
            app.status.clear();
            return;
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(m) = app.view.actions.as_mut() {
                m.selected = m.selected.saturating_sub(1);
            }
            return;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(m) = app.view.actions.as_mut() {
                m.selected = (m.selected + 1).min(m.items.len().saturating_sub(1));
            }
            return;
        }
        KeyCode::Enter => {}
        _ => return,
    }

    // Enter: act on the selected entry.
    let kind = app
        .view
        .actions
        .as_ref()
        .and_then(|m| m.items.get(m.selected))
        .map(|i| i.kind.clone());
    let Some(kind) = kind else { return };
    match kind {
        ActionKind::AddToPlaylistMenu { track_uri } => {
            let items: Vec<ActionItem> = app
                .browse
                .library
                .spotify_playlists
                .iter()
                .filter_map(|p| {
                    let id = p.uri.rsplit(':').next()?.to_string();
                    Some(ActionItem {
                        label: p.name.clone(),
                        kind: ActionKind::AddToPlaylist {
                            playlist_id: id,
                            track_uri: track_uri.clone(),
                        },
                    })
                })
                .collect();
            if items.is_empty() {
                app.status = "no playlists to add to".to_string();
                app.view.actions = None;
            } else {
                app.view.actions = Some(ActionMenu {
                    title: "Add to playlist".to_string(),
                    items,
                    selected: 0,
                });
            }
        }
        ActionKind::Play { uri, name } => {
            // Previously called engine.play_context directly, leaving
            // source/source_name stale: PLAYING FROM showed the wrong context
            // and resume-on-launch replayed the previous one.
            let shuffle = app.transport.shuffle;
            app.play_context_row(uri, name, shuffle);
            app.view.actions = None;
        }
        ActionKind::Open { uri, name } => {
            if myx::local::is_local_uri(&uri) {
                let items = app.local_detail_items(&uri, &name);
                let _ = detail_tx.send((uri, name, items));
            } else {
                app.status = format!("loading {name}…");
                spawn_detail_fetch(
                    app.svc.webapi.clone(),
                    app.svc.engine.try_session(),
                    uri,
                    name,
                    detail_tx.clone(),
                );
            }
            app.view.actions = None;
        }
        ActionKind::LocalQueue { uri } => {
            if let Some(track) = app.browse.local.by_uri.get(&uri).cloned() {
                if app.backend == BackendMode::Local && app.transport.playback_started {
                    match app.svc.local_player.queue_track(track) {
                        Ok(()) => {
                            app.sync_local_queue();
                            app.status = "added to local queue".to_string();
                        }
                        Err(e) => app.status = format!("queue failed: {e}"),
                    }
                } else {
                    let shuffle = app.transport.shuffle;
                    let name = track.title.clone();
                    app.play_local_tracks(
                        vec![track],
                        None,
                        0,
                        shuffle,
                        PlaySource::LocalList {
                            name: name.clone(),
                            uris: vec![uri],
                        },
                        name,
                    );
                }
            }
            app.view.actions = None;
        }
        ActionKind::AddToLocalPlaylistMenu { track_uri } => {
            let items: Vec<ActionItem> = app
                .browse
                .local
                .playlists
                .iter()
                .map(|p| ActionItem {
                    label: p.name.clone(),
                    kind: ActionKind::AddToLocalPlaylist {
                        m3u_path: p.path.clone(),
                        playlist_name: p.name.clone(),
                        track_uri: track_uri.clone(),
                    },
                })
                .collect();
            if items.is_empty() {
                app.status = "no .m3u playlists in local_playlists_dir".to_string();
                app.view.actions = None;
            } else {
                app.view.actions = Some(ActionMenu {
                    title: "Add to local playlist".to_string(),
                    items,
                    selected: 0,
                });
            }
        }
        ActionKind::AddToLocalPlaylist {
            m3u_path,
            playlist_name,
            track_uri,
        } => {
            if let Some(track) = app.browse.local.by_uri.get(&track_uri).cloned() {
                app.status = match myx::local::append_to_m3u(&m3u_path, &track) {
                    Ok(()) => {
                        let cfg = myx::config::get();
                        app.browse.local = myx::local::scan_local_library(
                            cfg.local_dir_path().as_deref(),
                            cfg.local_playlists_dir_path().as_deref(),
                        );
                        app.browse.library.apply_local(
                            &app.browse.local,
                            app.spotify_online,
                            app.browse.sort,
                        );
                        format!("added to {playlist_name}")
                    }
                    Err(e) => format!("couldn't update playlist: {e}"),
                };
            }
            app.view.actions = None;
        }
        ActionKind::CreateLocalPlaylist { name, track_uri } => {
            if let Some(track) = app.browse.local.by_uri.get(&track_uri).cloned() {
                let cfg = myx::config::get();
                if let Some(pl_dir) = cfg.local_playlists_dir_path() {
                    app.status = match myx::local::create_m3u(&pl_dir, &name, &track) {
                        Ok(path) => {
                            app.browse.local = myx::local::scan_local_library(
                                cfg.local_dir_path().as_deref(),
                                Some(&pl_dir),
                            );
                            app.browse.library.apply_local(
                                &app.browse.local,
                                app.spotify_online,
                                app.browse.sort,
                            );
                            let stem = path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("playlist");
                            format!("created {stem}.m3u")
                        }
                        Err(e) => format!("couldn't create playlist: {e}"),
                    };
                } else {
                    app.status = "local_playlists_dir is not set".to_string();
                }
            }
            app.view.actions = None;
        }
        ActionKind::CopyLink { uri } => {
            app.status = if copy_to_clipboard(&uri_to_url(&uri)) {
                "link copied".to_string()
            } else {
                "clipboard unavailable".to_string()
            };
            app.view.actions = None;
        }
        other => {
            spawn_action(app.svc.webapi.clone(), other, astatus_tx.clone());
            app.view.actions = None;
        }
    }
}

/// Copy text to the system clipboard via whatever tool is available.
pub(crate) fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let candidates: [(&str, &[&str]); 4] = [
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["-b", "-i"]),
        ("pbcopy", &[]),
    ];
    for (cmd, args) in candidates {
        if let Ok(mut child) = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut sin) = child.stdin.take() {
                let _ = sin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return true;
        }
    }
    false
}
