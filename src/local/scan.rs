//! Filesystem scanner for local audio folders, `.m3u`/`.m3u8` playlists,
//! audio tags, cover art, and sidecar `.lrc` / embedded lyrics.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};

use crate::lyrics::parse::parse_lrc;
use crate::reactive::derive_theme;
use crate::theme::Theme;

pub const LOCAL_TRACK_PREFIX: &str = "myx:local:track:";
pub const LOCAL_FOLDER_PREFIX: &str = "myx:local:folder:";
pub const LOCAL_M3U_PREFIX: &str = "myx:local:m3u:";
pub const LOCAL_PLAY_ALL_URI: &str = "myx:action:local-play";

const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "ogg", "wav", "m4a", "aac", "alac"];
const COVER_FILENAMES: &[&str] = &[
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "cover.webp",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "folder.webp",
    "album.jpg",
    "album.jpeg",
    "album.png",
    "album.webp",
];

pub fn is_local_uri(uri: &str) -> bool {
    uri.starts_with("myx:local:") || uri == LOCAL_PLAY_ALL_URI
}

pub fn local_track_path(uri: &str) -> Option<&Path> {
    uri.strip_prefix(LOCAL_TRACK_PREFIX).map(Path::new)
}

pub fn local_folder_path(uri: &str) -> Option<&Path> {
    uri.strip_prefix(LOCAL_FOLDER_PREFIX).map(Path::new)
}

pub fn local_m3u_path(uri: &str) -> Option<&Path> {
    uri.strip_prefix(LOCAL_M3U_PREFIX).map(Path::new)
}

pub fn track_uri(path: &Path) -> String {
    format!("{LOCAL_TRACK_PREFIX}{}", path.to_string_lossy())
}

pub fn folder_uri(path: &Path) -> String {
    format!("{LOCAL_FOLDER_PREFIX}{}", path.to_string_lossy())
}

pub fn m3u_uri(path: &Path) -> String {
    format!("{LOCAL_M3U_PREFIX}{}", path.to_string_lossy())
}

#[derive(Clone, Debug)]
pub struct LocalTrack {
    pub path: PathBuf,
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u32,
    pub folder_name: String,
}

impl LocalTrack {
    pub fn subtitle(&self) -> String {
        if !self.artist.is_empty() {
            self.artist.clone()
        } else if !self.folder_name.is_empty() {
            self.folder_name.clone()
        } else {
            "Local".to_string()
        }
    }
}

#[derive(Clone, Debug)]
pub struct LocalFolder {
    pub path: PathBuf,
    pub uri: String,
    pub name: String,
    pub tracks: Vec<LocalTrack>,
}

#[derive(Clone, Debug)]
pub struct LocalPlaylist {
    pub path: PathBuf,
    pub uri: String,
    pub name: String,
    pub tracks: Vec<LocalTrack>,
}

#[derive(Clone, Debug, Default)]
pub struct LocalIndex {
    pub all_tracks: Vec<LocalTrack>,
    pub root_tracks: Vec<LocalTrack>,
    pub folders: Vec<LocalFolder>,
    pub playlists: Vec<LocalPlaylist>,
    pub by_uri: HashMap<String, LocalTrack>,
    pub folders_by_uri: HashMap<String, usize>,
    pub playlists_by_uri: HashMap<String, usize>,
}

impl LocalIndex {
    /// Tracks belonging to a folder or `.m3u` context URI (or all local tracks).
    pub fn tracks_for_context(&self, uri: &str) -> Option<&[LocalTrack]> {
        if uri == LOCAL_PLAY_ALL_URI {
            return Some(&self.all_tracks);
        }
        if let Some(&idx) = self.folders_by_uri.get(uri) {
            return self.folders.get(idx).map(|f| f.tracks.as_slice());
        }
        if let Some(&idx) = self.playlists_by_uri.get(uri) {
            return self.playlists.get(idx).map(|p| p.tracks.as_slice());
        }
        None
    }

    /// Search local tracks only (no folders or playlists), matching every
    /// whitespace-separated word in any order across title, artist, album,
    /// folder name, or filename.
    pub fn search_tracks(&self, query: &str) -> Vec<&LocalTrack> {
        let words: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        self.all_tracks
            .iter()
            .filter(|t| {
                let fname = t
                    .path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let hay = format!(
                    "{} {} {} {} {}",
                    t.title, t.artist, t.album, t.folder_name, fname
                )
                .to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect()
    }
}

pub fn is_audio_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                let lower = ext.to_ascii_lowercase();
                AUDIO_EXTENSIONS.contains(&lower.as_str())
            })
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.'))
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| !is_hidden(p))
        .collect();
    entries.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    entries
}

fn collect_audio_recursive(dir: &Path, skip_dir: Option<&Path>, out: &mut Vec<PathBuf>) {
    for path in sorted_entries(dir) {
        if path.is_dir() {
            if skip_dir.is_some_and(|s| s == path) {
                continue;
            }
            collect_audio_recursive(&path, skip_dir, out);
        } else if is_audio_file(&path) {
            out.push(path);
        }
    }
}

pub fn probe_track(path: &Path, folder_name: &str) -> LocalTrack {
    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track")
        .to_string();
    let uri = track_uri(path);

    let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) else {
        return LocalTrack {
            path: path.to_path_buf(),
            uri,
            title: fallback_title,
            artist: String::new(),
            album: String::new(),
            duration_ms: 0,
            folder_name: folder_name.to_string(),
        };
    };

    let duration_ms = tagged.properties().duration().as_millis() as u32;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let title = tag
        .and_then(|t| t.title())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_title);
    let artist = tag
        .and_then(|t| t.artist())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let album = tag
        .and_then(|t| t.album())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    LocalTrack {
        path: path.to_path_buf(),
        uri,
        title,
        artist,
        album,
        duration_ms,
        folder_name: folder_name.to_string(),
    }
}

/// Scan `local_dir` (top-level category folders + root audio files) and
/// `playlists_dir` (`.m3u` / `.m3u8` playlists). Missing directories simply
/// produce empty lists.
pub fn scan_local_library(
    local_dir: Option<&Path>,
    playlists_dir: Option<&Path>,
) -> LocalIndex {
    let mut index = LocalIndex::default();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    if let Some(root) = local_dir.filter(|p| p.is_dir()) {
        let skip_playlists = playlists_dir.and_then(|p| p.canonicalize().ok());
        let root_canon = root.canonicalize().ok();
        let skip_if_inside = skip_playlists
            .as_ref()
            .filter(|pl| root_canon.as_ref().is_some_and(|rc| *pl != rc));

        for entry in sorted_entries(root) {
            if entry.is_dir() {
                if let Some(skip) = skip_if_inside {
                    if entry.canonicalize().ok().as_ref() == Some(skip) {
                        continue;
                    }
                }
                let folder_name = entry
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Folder")
                    .to_string();
                let mut files = Vec::new();
                collect_audio_recursive(&entry, skip_if_inside.map(PathBuf::as_path), &mut files);
                if files.is_empty() {
                    continue;
                }
                let mut tracks = Vec::with_capacity(files.len());
                for file in files {
                    let t = probe_track(&file, &folder_name);
                    seen_paths.insert(file);
                    index.by_uri.insert(t.uri.clone(), t.clone());
                    index.all_tracks.push(t.clone());
                    tracks.push(t);
                }
                let f_uri = folder_uri(&entry);
                let idx = index.folders.len();
                index.folders_by_uri.insert(f_uri.clone(), idx);
                index.folders.push(LocalFolder {
                    path: entry,
                    uri: f_uri,
                    name: folder_name,
                    tracks,
                });
            } else if is_audio_file(&entry) {
                let t = probe_track(&entry, "");
                seen_paths.insert(entry);
                index.by_uri.insert(t.uri.clone(), t.clone());
                index.all_tracks.push(t.clone());
                index.root_tracks.push(t);
            }
        }
    }

    if let Some(pl_dir) = playlists_dir.filter(|p| p.is_dir()) {
        for entry in sorted_entries(pl_dir) {
            if !entry.is_file() {
                continue;
            }
            let is_m3u = entry
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "m3u" | "m3u8"));
            if !is_m3u {
                continue;
            }
            let name = entry
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Playlist")
                .to_string();
            let tracks = parse_m3u(&entry, local_dir, &mut index.by_uri);
            let p_uri = m3u_uri(&entry);
            let idx = index.playlists.len();
            index.playlists_by_uri.insert(p_uri.clone(), idx);
            index.playlists.push(LocalPlaylist {
                path: entry,
                uri: p_uri,
                name,
                tracks,
            });
        }
    }

    // Ensure every track referenced by an .m3u outside `local_dir` is also
    // searchable / playable if desired, without duplicating ones already indexed.
    let mut extras = Vec::new();
    for pl in &index.playlists {
        for t in &pl.tracks {
            if seen_paths.insert(t.path.clone()) {
                extras.push(t.clone());
            }
        }
    }
    index.all_tracks.extend(extras);

    index
}

fn parse_m3u(
    m3u_path: &Path,
    local_dir: Option<&Path>,
    cache: &mut HashMap<String, LocalTrack>,
) -> Vec<LocalTrack> {
    let Ok(content) = std::fs::read_to_string(m3u_path) else {
        return Vec::new();
    };
    let m3u_dir = m3u_path.parent();
    let mut tracks = Vec::new();
    let mut pending_extinf_title: Option<String> = None;

    for raw in content.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            pending_extinf_title = rest
                .split_once(',')
                .map(|(_, t)| t.trim().to_string())
                .filter(|t| !t.is_empty());
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        let resolved = resolve_m3u_entry(line, m3u_dir, local_dir);
        let extinf = pending_extinf_title.take();
        let Some(path) = resolved else {
            crate::liblog::liblog(format!(
                "local: missing .m3u entry {line:?} in {}",
                m3u_path.display()
            ));
            continue;
        };
        if !is_audio_file(&path) {
            continue;
        }
        let uri = track_uri(&path);
        let track = if let Some(cached) = cache.get(&uri) {
            cached.clone()
        } else {
            let folder = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("");
            let mut t = probe_track(&path, folder);
            if t.title == path.file_stem().and_then(|s| s.to_str()).unwrap_or("") {
                if let Some(ext_title) = extinf {
                    t.title = ext_title;
                }
            }
            cache.insert(uri, t.clone());
            t
        };
        tracks.push(track);
    }

    tracks
}

fn resolve_m3u_entry(entry: &str, m3u_dir: Option<&Path>, local_dir: Option<&Path>) -> Option<PathBuf> {
    let cleaned = entry.strip_prefix("file://").unwrap_or(entry);
    let candidate = Path::new(cleaned);
    if candidate.is_absolute() && candidate.is_file() {
        return Some(candidate.to_path_buf());
    }
    if let Some(dir) = m3u_dir {
        let p = dir.join(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(root) = local_dir {
        let p = root.join(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Append a local track path to an existing `.m3u` playlist file.
pub fn append_to_m3u(m3u_path: &Path, track: &LocalTrack) -> std::io::Result<()> {
    use std::io::Write;
    let existing = std::fs::read_to_string(m3u_path).unwrap_or_default();
    let needs_newline = !existing.is_empty() && !existing.ends_with('\n');
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(m3u_path)?;
    if needs_newline {
        writeln!(f)?;
    }
    let secs = track.duration_ms / 1000;
    if track.artist.is_empty() {
        writeln!(f, "#EXTINF:{secs},{}", track.title)?;
    } else {
        writeln!(f, "#EXTINF:{secs},{} - {}", track.artist, track.title)?;
    }
    writeln!(f, "{}", track.path.to_string_lossy())?;
    Ok(())
}

/// Create a new `.m3u` playlist file in `playlists_dir` seeded with `track`.
pub fn create_m3u(playlists_dir: &Path, name: &str, track: &LocalTrack) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(playlists_dir)?;
    let safe: String = name
        .chars()
        .map(|c| if c == '/' || c == '\\' || c == '\0' { '_' } else { c })
        .collect();
    let safe = safe.trim();
    let base = if safe.is_empty() { "Local Playlist" } else { safe };
    let mut path = playlists_dir.join(format!("{base}.m3u"));
    let mut n = 2usize;
    while path.exists() {
        path = playlists_dir.join(format!("{base} ({n}).m3u"));
        n += 1;
    }
    std::fs::write(&path, "#EXTM3U\n")?;
    append_to_m3u(&path, track)?;
    Ok(path)
}

/// Loaded metadata, artwork, and derived theme for a local track.
pub struct LocalTrackMeta {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u32,
    pub image: Option<image::DynamicImage>,
    pub theme: Option<Theme>,
}

pub fn read_local_track_meta(path: &Path) -> LocalTrackMeta {
    let folder_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let basic = probe_track(path, folder_name);

    let mut image: Option<image::DynamicImage> = None;
    if let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) {
        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            let pics = tag.pictures();
            let chosen = pics
                .iter()
                .find(|p| p.pic_type() == PictureType::CoverFront)
                .or_else(|| pics.first());
            if let Some(pic) = chosen {
                image = image::load_from_memory(pic.data()).ok();
            }
        }
    }

    if image.is_none() {
        image = find_sidecar_cover(path);
    }

    let theme = image.as_ref().map(|img| derive_theme(img, "album ✦"));

    LocalTrackMeta {
        uri: basic.uri,
        title: basic.title,
        artist: basic.artist,
        album: basic.album,
        duration_ms: basic.duration_ms,
        image,
        theme,
    }
}

fn find_sidecar_cover(track_path: &Path) -> Option<image::DynamicImage> {
    let dir = track_path.parent()?;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return None;
    };
    let entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|ent| ent.path())).collect();
    for target in COVER_FILENAMES {
        if let Some(found) = entries.iter().find(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(target))
        }) {
            if let Ok(bytes) = std::fs::read(found) {
                if let Ok(img) = image::load_from_memory(&bytes) {
                    return Some(img);
                }
            }
        }
    }
    None
}

/// Read local lyrics from a sidecar `.lrc` file or embedded `Lyrics` tag.
pub fn read_local_lyrics(path: &Path) -> Option<(Vec<(u32, String)>, bool)> {
    let lrc_path = path.with_extension("lrc");
    if lrc_path.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&lrc_path) {
            let parsed = parse_lrc(&raw);
            if !parsed.is_empty() {
                return Some((parsed, true));
            }
            let plain: Vec<(u32, String)> = raw
                .lines()
                .map(|l| (0u32, l.to_string()))
                .filter(|(_, l)| !l.trim().is_empty())
                .collect();
            if !plain.is_empty() {
                return Some((plain, false));
            }
        }
    }

    if let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) {
        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            if let Some(text) = tag.get_string(ItemKey::Lyrics) {
                let parsed = parse_lrc(text);
                if !parsed.is_empty() {
                    return Some((parsed, true));
                }
                let plain: Vec<(u32, String)> = text
                    .lines()
                    .map(|l| (0u32, l.to_string()))
                    .filter(|(_, l)| !l.trim().is_empty())
                    .collect();
                if !plain.is_empty() {
                    return Some((plain, false));
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_folders_root_tracks_and_m3u_playlists() {
        let root = std::env::temp_dir().join(format!("myx-local-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let music = root.join("music");
        let rock = music.join("Rock");
        let playlists = root.join("playlists");
        std::fs::create_dir_all(&rock).unwrap();
        std::fs::create_dir_all(&playlists).unwrap();

        std::fs::write(music.join("loose.mp3"), b"").unwrap();
        std::fs::write(rock.join("anthem.flac"), b"").unwrap();
        std::fs::write(rock.join("notes.txt"), b"ignore").unwrap();

        std::fs::write(
            playlists.join("Mix.m3u"),
            format!(
                "#EXTM3U\n#EXTINF:120,Custom Title\n{}\nloose.mp3\nmissing.mp3\n",
                rock.join("anthem.flac").display()
            ),
        )
        .unwrap();

        let idx = scan_local_library(Some(&music), Some(&playlists));
        assert_eq!(idx.folders.len(), 1);
        assert_eq!(idx.folders[0].name, "Rock");
        assert_eq!(idx.folders[0].tracks.len(), 1);
        assert_eq!(idx.root_tracks.len(), 1);
        assert_eq!(idx.root_tracks[0].title, "loose");
        assert_eq!(idx.playlists.len(), 1);
        assert_eq!(idx.playlists[0].name, "Mix");
        assert_eq!(idx.playlists[0].tracks.len(), 2);

        let hits = idx.search_tracks("rock anthem");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "anthem");

        let _ = std::fs::remove_dir_all(&root);
    }
}
