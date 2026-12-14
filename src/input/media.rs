//! OS media-key input (souvlaki media controls).

use crate::*;

pub(crate) fn consume_media_event<T>(
    event: Result<T, flume::RecvError>,
    open: &mut bool,
) -> Option<T> {
    match event {
        Ok(event) => Some(event),
        Err(_) => {
            *open = false;
            None
        }
    }
}

pub(crate) fn handle_media_control_event(
    app: &mut App,
    ev: MediaControlEvent,
    radio_tx: &flume::Sender<Result<Radio, String>>,
) {
    match ev {
        MediaControlEvent::Next => {
            match app.backend {
                BackendMode::Spotify => {
                    let _ = app.svc.engine.next();
                }
                BackendMode::Local => {
                    let _ = app.svc.local_player.next();
                }
            }
        }
        MediaControlEvent::Previous => {
            match app.backend {
                BackendMode::Spotify => {
                    let _ = app.svc.engine.prev();
                }
                BackendMode::Local => {
                    let _ = app.svc.local_player.prev();
                }
            }
        }
        MediaControlEvent::Toggle => {
            if app.transport.playback_started {
                match app.backend {
                    BackendMode::Spotify => {
                        let _ = app.svc.engine.toggle();
                    }
                    BackendMode::Local => {
                        let _ = app.svc.local_player.toggle();
                    }
                }
            } else {
                // Resume the persisted source (context/radio/liked/local).
                resume_source(app, radio_tx);
            }
        }
        MediaControlEvent::Play => {
            if app.transport.playback_started {
                match app.backend {
                    BackendMode::Spotify => {
                        let _ = app.svc.engine.play();
                    }
                    BackendMode::Local => {
                        let _ = app.svc.local_player.play();
                    }
                }
            } else {
                // Resume the persisted source (context/radio/liked/local).
                resume_source(app, radio_tx);
            }
        }
        MediaControlEvent::Pause => {
            match app.backend {
                BackendMode::Spotify => {
                    let _ = app.svc.engine.pause();
                }
                BackendMode::Local => {
                    let _ = app.svc.local_player.pause();
                }
            }
        }
        MediaControlEvent::Stop => {
            match app.backend {
                BackendMode::Spotify => app.svc.engine.stop(),
                BackendMode::Local => app.svc.local_player.stop(),
            }
        }
        MediaControlEvent::Seek(direction) => match direction {
            SeekDirection::Backward => app.playback.seek_step(-5_000),
            SeekDirection::Forward => app.playback.seek_step(5_000),
        },
        MediaControlEvent::SeekBy(direction, duration) => match direction {
            SeekDirection::Backward => app.playback.seek_step(-(duration.as_millis() as i64)),
            SeekDirection::Forward => app.playback.seek_step(duration.as_millis() as i64),
        },
        MediaControlEvent::SetPosition(MediaPosition(duration)) => {
            app.playback.seek_to_backend(
                &app.svc.engine,
                &app.svc.local_player,
                app.backend,
                duration.as_millis() as u32,
            );
        }
        _ => {}
    }
}
