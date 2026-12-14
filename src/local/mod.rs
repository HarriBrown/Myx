//! Local audio library scanning, metadata/artwork reading, `.m3u` playlists,
//! and local playback through `myx`'s shared EQ + FFT visualizer sink pipeline.

pub mod player;
pub mod scan;

pub use player::{LocalCommandError, LocalPlayer};
pub use scan::{
    append_to_m3u, create_m3u, is_local_uri, local_folder_path, local_m3u_path, local_track_path,
    read_local_lyrics, read_local_track_meta, scan_local_library, LocalFolder, LocalIndex,
    LocalPlaylist, LocalTrack, LOCAL_FOLDER_PREFIX, LOCAL_M3U_PREFIX, LOCAL_PLAY_ALL_URI,
    LOCAL_TRACK_PREFIX,
};
