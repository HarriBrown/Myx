//! Local audio decoder and player feeding `myx`'s shared `EqualizerSink` ->
//! `VisualizationSink` -> `audio_backend` pipeline.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use librespot_playback::audio_backend::{self, Sink};
use librespot_playback::config::AudioFormat;
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use rand::seq::SliceRandom;
use symphonia::core::audio::{AudioBufferRef, SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

use crate::audio::output::{output_available, SilentSink};
use crate::audio::{EqualizerControl, EqualizerSink, VisBands, VisualizationSink};
use crate::engine::{EngineEvent, Repeat};
use crate::liblog::liblog;
use crate::local::LocalTrack;

const TARGET_SAMPLE_RATE: u32 = 44_100;
const CHUNK_FRAMES: usize = 1024;
const POSITION_TICK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
pub struct LocalCommandError(pub String);

impl std::fmt::Display for LocalCommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LocalCommandError {}

enum LocalCmd {
    PlayList {
        tracks: Vec<LocalTrack>,
        start_uri: Option<String>,
        start_position_ms: u32,
        shuffle: bool,
    },
    Queue(LocalTrack),
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Prev,
    Seek(u32),
    SetShuffle(bool),
    SetRepeat(Repeat),
}

#[derive(Clone)]
pub struct LocalPlayer {
    cmd_tx: Option<flume::Sender<LocalCmd>>,
    repeat: Arc<Mutex<Repeat>>,
    up_next: Arc<Mutex<Vec<(String, String)>>>,
    has_playback: Arc<AtomicBool>,
    volume: Arc<AtomicU16>,
}

impl LocalPlayer {
    pub fn spawn(
        events: flume::Sender<EngineEvent>,
        bands: Arc<Mutex<VisBands>>,
        equalizer: EqualizerControl,
        initial_volume_pct: u8,
        initial_repeat: Repeat,
    ) -> Self {
        let (cmd_tx, cmd_rx) = flume::unbounded();
        let repeat = Arc::new(Mutex::new(initial_repeat));
        let up_next = Arc::new(Mutex::new(Vec::new()));
        let has_playback = Arc::new(AtomicBool::new(false));
        let vol_u16 = (u32::from(initial_volume_pct.clamp(0, 100)) * 65535 / 100) as u16;
        let volume = Arc::new(AtomicU16::new(vol_u16));

        let worker_repeat = Arc::clone(&repeat);
        let worker_up_next = Arc::clone(&up_next);
        let worker_has = Arc::clone(&has_playback);
        let worker_vol = Arc::clone(&volume);

        std::thread::Builder::new()
            .name("myx-local-player".to_string())
            .spawn(move || {
                worker_loop(
                    cmd_rx,
                    events,
                    bands,
                    equalizer,
                    worker_repeat,
                    worker_up_next,
                    worker_has,
                    worker_vol,
                );
            })
            .expect("spawn local audio player thread");

        Self {
            cmd_tx: Some(cmd_tx),
            repeat,
            up_next,
            has_playback,
            volume,
        }
    }

    pub fn detached() -> Self {
        Self {
            cmd_tx: None,
            repeat: Arc::new(Mutex::new(Repeat::Off)),
            up_next: Arc::new(Mutex::new(Vec::new())),
            has_playback: Arc::new(AtomicBool::new(false)),
            volume: Arc::new(AtomicU16::new(52428)),
        }
    }

    fn send(&self, cmd: LocalCmd) -> Result<()> {
        let Some(tx) = &self.cmd_tx else {
            return Err(anyhow!("local player unavailable"));
        };
        tx.send(cmd).map_err(|_| anyhow!("local player stopped"))
    }

    pub fn play_tracks(
        &self,
        tracks: Vec<LocalTrack>,
        start_uri: Option<String>,
        start_position_ms: u32,
        shuffle: bool,
    ) -> Result<()> {
        if tracks.is_empty() {
            return Err(anyhow!("no local tracks to play"));
        }
        self.send(LocalCmd::PlayList {
            tracks,
            start_uri,
            start_position_ms,
            shuffle,
        })
    }

    pub fn queue_track(&self, track: LocalTrack) -> Result<()> {
        self.send(LocalCmd::Queue(track))
    }

    pub fn play(&self) -> Result<()> {
        self.send(LocalCmd::Play)
    }

    pub fn pause(&self) -> Result<()> {
        self.send(LocalCmd::Pause)
    }

    pub fn toggle(&self) -> Result<()> {
        self.send(LocalCmd::Toggle)
    }

    pub fn stop(&self) {
        let _ = self.send(LocalCmd::Stop);
    }

    pub fn next(&self) -> Result<()> {
        self.send(LocalCmd::Next)
    }

    pub fn prev(&self) -> Result<()> {
        self.send(LocalCmd::Prev)
    }

    pub fn seek(&self, position_ms: u32) -> Result<()> {
        self.send(LocalCmd::Seek(position_ms))
    }

    pub fn set_shuffle(&self, on: bool) -> Result<()> {
        self.send(LocalCmd::SetShuffle(on))
    }

    pub fn set_volume(&self, vol: u16) {
        self.volume.store(vol, Ordering::Relaxed);
    }

    pub fn repeat_mode(&self) -> Repeat {
        *self.repeat.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_repeat(&self, mode: Repeat) -> Result<()> {
        *self.repeat.lock().unwrap_or_else(PoisonError::into_inner) = mode;
        if self.cmd_tx.is_some() {
            self.send(LocalCmd::SetRepeat(mode))?;
        }
        Ok(())
    }

    pub fn up_next(&self) -> Vec<(String, String)> {
        self.up_next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn has_playback(&self) -> bool {
        self.has_playback.load(Ordering::Relaxed)
    }
}

struct QueueState {
    tracks: Vec<LocalTrack>,
    order: Vec<usize>,
    cursor: usize,
    user_queue: VecDeque<LocalTrack>,
    override_track: Option<LocalTrack>,
    shuffle: bool,
}

impl QueueState {
    fn new() -> Self {
        Self {
            tracks: Vec::new(),
            order: Vec::new(),
            cursor: 0,
            user_queue: VecDeque::new(),
            override_track: None,
            shuffle: false,
        }
    }

    fn load(&mut self, tracks: Vec<LocalTrack>, start_uri: Option<&str>, shuffle: bool) {
        self.tracks = tracks;
        self.shuffle = shuffle;
        self.user_queue.clear();
        self.override_track = None;
        self.rebuild_order(start_uri, false);
    }

    fn rebuild_order(&mut self, anchor_uri: Option<&str>, keep_cursor_first: bool) {
        let n = self.tracks.len();
        if n == 0 {
            self.order.clear();
            self.cursor = 0;
            return;
        }
        let anchor_idx = anchor_uri.and_then(|u| self.tracks.iter().position(|t| t.uri == u));
        if self.shuffle {
            let mut rng = rand::rng();
            let mut rest: Vec<usize> = (0..n).filter(|&i| Some(i) != anchor_idx).collect();
            rest.shuffle(&mut rng);
            self.order.clear();
            if let Some(a) = anchor_idx {
                self.order.push(a);
            }
            self.order.extend(rest);
            self.cursor = 0;
        } else {
            self.order = (0..n).collect();
            self.cursor = if keep_cursor_first {
                0
            } else {
                anchor_idx.unwrap_or(0)
            };
        }
    }

    fn set_shuffle(&mut self, on: bool) {
        if self.shuffle == on {
            return;
        }
        self.shuffle = on;
        let current_uri = self.current_track().map(|t| t.uri.clone());
        self.rebuild_order(current_uri.as_deref(), false);
    }

    fn current_track(&self) -> Option<&LocalTrack> {
        if let Some(ov) = &self.override_track {
            return Some(ov);
        }
        self.order
            .get(self.cursor)
            .and_then(|&idx| self.tracks.get(idx))
    }

    fn advance(&mut self, repeat: Repeat, manual_skip: bool) -> Option<LocalTrack> {
        if !manual_skip && repeat == Repeat::One {
            return self.current_track().cloned();
        }
        if let Some(queued) = self.user_queue.pop_front() {
            self.override_track = Some(queued.clone());
            return Some(queued);
        }
        self.override_track = None;
        if self.order.is_empty() {
            return None;
        }
        if self.cursor + 1 < self.order.len() {
            self.cursor += 1;
            return self.current_track().cloned();
        }
        if repeat == Repeat::All {
            if self.shuffle {
                let mut rng = rand::rng();
                self.order.shuffle(&mut rng);
            }
            self.cursor = 0;
            return self.current_track().cloned();
        }
        None
    }

    fn retreat(&mut self, repeat: Repeat) -> Option<LocalTrack> {
        self.override_track = None;
        if self.order.is_empty() {
            return None;
        }
        if self.cursor > 0 {
            self.cursor -= 1;
            return self.current_track().cloned();
        }
        if repeat == Repeat::All {
            self.cursor = self.order.len() - 1;
            return self.current_track().cloned();
        }
        self.current_track().cloned()
    }

    fn up_next(&self, repeat: Repeat) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for t in &self.user_queue {
            let label = if t.artist.is_empty() {
                t.title.clone()
            } else {
                format!("{} — {}", t.title, t.artist)
            };
            out.push((label, t.uri.clone()));
        }
        if !self.order.is_empty() {
            let tail = &self.order[(self.cursor + 1).min(self.order.len())..];
            for &idx in tail {
                if out.len() >= 30 {
                    break;
                }
                if let Some(t) = self.tracks.get(idx) {
                    let label = if t.artist.is_empty() {
                        t.title.clone()
                    } else {
                        format!("{} — {}", t.title, t.artist)
                    };
                    out.push((label, t.uri.clone()));
                }
            }
            if repeat == Repeat::All && out.len() < 30 {
                for &idx in &self.order[..=self.cursor.min(self.order.len() - 1)] {
                    if out.len() >= 30 {
                        break;
                    }
                    if let Some(t) = self.tracks.get(idx) {
                        let label = if t.artist.is_empty() {
                            t.title.clone()
                        } else {
                            format!("{} — {}", t.title, t.artist)
                        };
                        out.push((label, t.uri.clone()));
                    }
                }
            }
        }
        out
    }
}

struct ActiveDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sample_buf: Option<SampleBuffer<f64>>,
    resampler: LinearResampler,
    pending_out: Vec<f64>,
}

impl ActiveDecoder {
    fn open(track: &LocalTrack, seek_ms: u32) -> Result<Self> {
        let file = std::fs::File::open(&track.path)
            .with_context(|| format!("open {}", track.path.display()))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = track.path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .with_context(|| format!("probe {}", track.path.display()))?;

        let mut format = probed.format;
        let audio_track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| anyhow!("no audio track in {}", track.path.display()))?;
        let track_id = audio_track.id;
        let mut decoder = symphonia::default::get_codecs()
            .make(&audio_track.codec_params, &DecoderOptions::default())
            .with_context(|| format!("unsupported codec in {}", track.path.display()))?;

        if seek_ms > 0 {
            let secs = seek_ms / 1000;
            let frac = (seek_ms % 1000) as f64 / 1000.0;
            let _ = format.seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::new(u64::from(secs), frac),
                    track_id: Some(track_id),
                },
            );
            decoder.reset();
        }

        Ok(Self {
            format,
            decoder,
            track_id,
            sample_buf: None,
            resampler: LinearResampler::new(),
            pending_out: Vec::with_capacity(CHUNK_FRAMES * 4),
        })
    }

    fn seek(&mut self, target_ms: u32) -> Result<()> {
        let secs = target_ms / 1000;
        let frac = (target_ms % 1000) as f64 / 1000.0;
        self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::new(u64::from(secs), frac),
                track_id: Some(self.track_id),
            },
        )?;
        self.decoder.reset();
        self.resampler.reset();
        self.pending_out.clear();
        Ok(())
    }

    /// Decode until `pending_out` has at least `CHUNK_FRAMES * 2` interleaved
    /// stereo samples at 44.1 kHz, or EOF is reached (`Ok(false)`).
    fn fill_chunk(&mut self) -> Result<bool> {
        let target_samples = CHUNK_FRAMES * 2;
        while self.pending_out.len() < target_samples {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(!self.pending_out.is_empty());
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(buf) => buf,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(!self.pending_out.is_empty());
                }
                Err(e) => return Err(e.into()),
            };
            push_decoded(
                decoded,
                &mut self.sample_buf,
                &mut self.resampler,
                &mut self.pending_out,
            );
        }
        Ok(true)
    }

    fn take_chunk(&mut self) -> Vec<f64> {
        let take = self.pending_out.len().min(CHUNK_FRAMES * 2);
        self.pending_out.drain(..take).collect()
    }
}

fn push_decoded(
    decoded: AudioBufferRef<'_>,
    sample_buf: &mut Option<SampleBuffer<f64>>,
    resampler: &mut LinearResampler,
    out: &mut Vec<f64>,
) {
    let spec: SignalSpec = *decoded.spec();
    let cap = decoded.capacity() as u64;
    let buf = match sample_buf {
        Some(b) if b.capacity() >= decoded.frames() * spec.channels.count() => b,
        _ => {
            *sample_buf = Some(SampleBuffer::new(cap, spec));
            sample_buf.as_mut().unwrap()
        }
    };
    buf.copy_interleaved_ref(decoded);
    let ch = spec.channels.count().max(1);
    let rate = spec.rate.max(1);
    resampler.push_interleaved(buf.samples(), ch, rate, out);
}

struct LinearResampler {
    pos: f64,
    prev_l: f64,
    prev_r: f64,
    has_prev: bool,
}

impl LinearResampler {
    fn new() -> Self {
        Self {
            pos: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            has_prev: false,
        }
    }

    fn reset(&mut self) {
        self.pos = 0.0;
        self.prev_l = 0.0;
        self.prev_r = 0.0;
        self.has_prev = false;
    }

    fn push_interleaved(&mut self, samples: &[f64], channels: usize, src_rate: u32, out: &mut Vec<f64>) {
        let frames = samples.len() / channels;
        if frames == 0 {
            return;
        }
        let sample_lr = |idx: usize| -> (f64, f64) {
            let base = idx * channels;
            let l = samples[base];
            let r = if channels >= 2 { samples[base + 1] } else { l };
            (l, r)
        };

        if src_rate == TARGET_SAMPLE_RATE {
            for i in 0..frames {
                let (l, r) = sample_lr(i);
                out.push(l);
                out.push(r);
            }
            let last = sample_lr(frames - 1);
            self.prev_l = last.0;
            self.prev_r = last.1;
            self.has_prev = true;
            return;
        }

        let step = f64::from(src_rate) / f64::from(TARGET_SAMPLE_RATE);
        if !self.has_prev {
            let first = sample_lr(0);
            self.prev_l = first.0;
            self.prev_r = first.1;
            self.has_prev = true;
        }

        while self.pos < frames as f64 {
            let i0 = self.pos.floor() as isize;
            let frac = self.pos - self.pos.floor();
            let (l0, r0) = if i0 < 0 {
                (self.prev_l, self.prev_r)
            } else {
                sample_lr((i0 as usize).min(frames - 1))
            };
            let i1 = (i0 + 1).max(0) as usize;
            let (l1, r1) = if i1 < frames {
                sample_lr(i1)
            } else {
                sample_lr(frames - 1)
            };
            out.push(l0 + (l1 - l0) * frac);
            out.push(r0 + (r1 - r0) * frac);
            self.pos += step;
        }
        self.pos -= frames as f64;
        let last = sample_lr(frames - 1);
        self.prev_l = last.0;
        self.prev_r = last.1;
    }
}

fn open_sink(
    bands: &Arc<Mutex<VisBands>>,
    equalizer: &EqualizerControl,
    events: &flume::Sender<EngineEvent>,
) -> Box<dyn Sink> {
    let real: Box<dyn Sink> = if output_available() {
        let backend = audio_backend::find(None).expect("an audio backend should be available");
        backend(None, AudioFormat::default())
    } else {
        let _ = events.send(EngineEvent::NoAudioOutput);
        Box::new(SilentSink)
    };
    let visualizer = Box::new(VisualizationSink::new(
        real,
        Arc::clone(bands),
        TARGET_SAMPLE_RATE as f32,
    ));
    let mut sink: Box<dyn Sink> = Box::new(EqualizerSink::new(visualizer, Arc::clone(equalizer)));
    let _ = sink.start();
    sink
}

fn clear_bands(bands: &Arc<Mutex<VisBands>>) {
    if let Ok(mut b) = bands.lock() {
        b.values.fill(0.0);
        b.peak_envelope = 1e-6;
        b.is_active = false;
    }
}

fn set_bands_active(bands: &Arc<Mutex<VisBands>>, active: bool) {
    if let Ok(mut b) = bands.lock() {
        b.is_active = active;
        if !active {
            b.values.fill(0.0);
        }
    }
}

fn volume_gain(vol_u16: u16) -> f64 {
    let norm = f64::from(vol_u16) / 65535.0;
    norm * norm
}

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    cmd_rx: flume::Receiver<LocalCmd>,
    events: flume::Sender<EngineEvent>,
    bands: Arc<Mutex<VisBands>>,
    equalizer: EqualizerControl,
    repeat: Arc<Mutex<Repeat>>,
    up_next: Arc<Mutex<Vec<(String, String)>>>,
    has_playback: Arc<AtomicBool>,
    volume: Arc<AtomicU16>,
) {
    let mut queue = QueueState::new();
    let mut current: Option<LocalTrack> = None;
    let mut decoder: Option<ActiveDecoder> = None;
    let mut sink: Option<Box<dyn Sink>> = None;
    let mut converter = Converter::new(None);
    let mut is_playing = false;
    let mut base_pos_ms: u32 = 0;
    let mut play_started_at = Instant::now();
    let mut last_pos_emit = Instant::now();

    let sync_up_next = |q: &QueueState, r: Repeat| {
        if let Ok(mut guard) = up_next.lock() {
            *guard = q.up_next(r);
        }
    };

    let current_pos_ms = |playing: bool, base: u32, started: Instant, dur: u32| -> u32 {
        let pos = if playing {
            base.saturating_add(started.elapsed().as_millis() as u32)
        } else {
            base
        };
        if dur > 0 {
            pos.min(dur)
        } else {
            pos
        }
    };

    let start_track = |track: LocalTrack,
                       seek_ms: u32,
                       cur: &mut Option<LocalTrack>,
                       dec: &mut Option<ActiveDecoder>,
                       snk: &mut Option<Box<dyn Sink>>,
                       playing: &mut bool,
                       base_ms: &mut u32,
                       started: &mut Instant,
                       last_emit: &mut Instant| {
        // Drop old sink immediately so pause/skip never blocks waiting to drain.
        drop(snk.take());
        clear_bands(&bands);
        *dec = None;

        let uri = track.uri.clone();
        match ActiveDecoder::open(&track, seek_ms) {
            Ok(d) => {
                let s = open_sink(&bands, &equalizer, &events);
                set_bands_active(&bands, true);
                has_playback.store(true, Ordering::Relaxed);
                *dec = Some(d);
                *snk = Some(s);
                *cur = Some(track);
                *playing = true;
                *base_ms = seek_ms;
                *started = Instant::now();
                *last_emit = Instant::now();
                let _ = events.send(EngineEvent::TrackChanged { uri: uri.clone() });
                let _ = events.send(EngineEvent::Playing {
                    uri,
                    position_ms: seek_ms,
                });
            }
            Err(e) => {
                liblog(format!("local: failed to open {}: {e:#}", track.path.display()));
                *playing = false;
                *cur = None;
                has_playback.store(false, Ordering::Relaxed);
                let _ = events.send(EngineEvent::Stopped);
            }
        }
    };

    loop {
        if !is_playing || decoder.is_none() {
            let Ok(cmd) = cmd_rx.recv() else {
                break;
            };
            let rep = *repeat.lock().unwrap_or_else(PoisonError::into_inner);
            match cmd {
                LocalCmd::PlayList {
                    tracks,
                    start_uri,
                    start_position_ms,
                    shuffle,
                } => {
                    queue.load(tracks, start_uri.as_deref(), shuffle);
                    sync_up_next(&queue, rep);
                    if let Some(t) = queue.current_track().cloned() {
                        start_track(
                            t,
                            start_position_ms,
                            &mut current,
                            &mut decoder,
                            &mut sink,
                            &mut is_playing,
                            &mut base_pos_ms,
                            &mut play_started_at,
                            &mut last_pos_emit,
                        );
                    }
                }
                LocalCmd::Queue(t) => {
                    queue.user_queue.push_back(t);
                    sync_up_next(&queue, rep);
                }
                LocalCmd::Play | LocalCmd::Toggle => {
                    if let Some(t) = current.clone() {
                        start_track(
                            t,
                            base_pos_ms,
                            &mut current,
                            &mut decoder,
                            &mut sink,
                            &mut is_playing,
                            &mut base_pos_ms,
                            &mut play_started_at,
                            &mut last_pos_emit,
                        );
                    }
                }
                LocalCmd::Pause => {}
                LocalCmd::Stop => {
                    drop(sink.take());
                    decoder = None;
                    current = None;
                    is_playing = false;
                    base_pos_ms = 0;
                    has_playback.store(false, Ordering::Relaxed);
                    clear_bands(&bands);
                    let _ = events.send(EngineEvent::Stopped);
                }
                LocalCmd::Next => {
                    let next_rep = rep.after_skip();
                    *repeat.lock().unwrap_or_else(PoisonError::into_inner) = next_rep;
                    if let Some(t) = queue.advance(next_rep, true) {
                        sync_up_next(&queue, next_rep);
                        start_track(
                            t,
                            0,
                            &mut current,
                            &mut decoder,
                            &mut sink,
                            &mut is_playing,
                            &mut base_pos_ms,
                            &mut play_started_at,
                            &mut last_pos_emit,
                        );
                    }
                }
                LocalCmd::Prev => {
                    let target = if base_pos_ms > 3000 {
                        current.clone()
                    } else {
                        queue.retreat(rep)
                    };
                    if let Some(t) = target {
                        sync_up_next(&queue, rep);
                        start_track(
                            t,
                            0,
                            &mut current,
                            &mut decoder,
                            &mut sink,
                            &mut is_playing,
                            &mut base_pos_ms,
                            &mut play_started_at,
                            &mut last_pos_emit,
                        );
                    }
                }
                LocalCmd::Seek(ms) => {
                    if let Some(t) = current.as_ref() {
                        base_pos_ms = if t.duration_ms > 0 {
                            ms.min(t.duration_ms)
                        } else {
                            ms
                        };
                        let _ = events.send(EngineEvent::PositionCorrection {
                            uri: t.uri.clone(),
                            position_ms: base_pos_ms,
                        });
                    }
                }
                LocalCmd::SetShuffle(on) => {
                    queue.set_shuffle(on);
                    sync_up_next(&queue, rep);
                }
                LocalCmd::SetRepeat(r) => {
                    sync_up_next(&queue, r);
                }
            }
            continue;
        }

        // Drain any pending commands without blocking while playing.
        let mut restart_or_stop = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            let rep = *repeat.lock().unwrap_or_else(PoisonError::into_inner);
            match cmd {
                LocalCmd::PlayList {
                    tracks,
                    start_uri,
                    start_position_ms,
                    shuffle,
                } => {
                    queue.load(tracks, start_uri.as_deref(), shuffle);
                    sync_up_next(&queue, rep);
                    if let Some(t) = queue.current_track().cloned() {
                        start_track(
                            t,
                            start_position_ms,
                            &mut current,
                            &mut decoder,
                            &mut sink,
                            &mut is_playing,
                            &mut base_pos_ms,
                            &mut play_started_at,
                            &mut last_pos_emit,
                        );
                    }
                    restart_or_stop = true;
                    break;
                }
                LocalCmd::Queue(t) => {
                    queue.user_queue.push_back(t);
                    sync_up_next(&queue, rep);
                }
                LocalCmd::Play => {}
                LocalCmd::Pause | LocalCmd::Toggle => {
                    if let Some(t) = current.as_ref() {
                        base_pos_ms = current_pos_ms(
                            is_playing,
                            base_pos_ms,
                            play_started_at,
                            t.duration_ms,
                        );
                        let uri = t.uri.clone();
                        drop(sink.take());
                        decoder = None;
                        is_playing = false;
                        set_bands_active(&bands, false);
                        let _ = events.send(EngineEvent::Paused {
                            uri,
                            position_ms: base_pos_ms,
                        });
                    }
                    restart_or_stop = true;
                    break;
                }
                LocalCmd::Stop => {
                    drop(sink.take());
                    decoder = None;
                    current = None;
                    is_playing = false;
                    base_pos_ms = 0;
                    has_playback.store(false, Ordering::Relaxed);
                    clear_bands(&bands);
                    let _ = events.send(EngineEvent::Stopped);
                    restart_or_stop = true;
                    break;
                }
                LocalCmd::Next => {
                    let next_rep = rep.after_skip();
                    *repeat.lock().unwrap_or_else(PoisonError::into_inner) = next_rep;
                    if let Some(t) = queue.advance(next_rep, true) {
                        sync_up_next(&queue, next_rep);
                        start_track(
                            t,
                            0,
                            &mut current,
                            &mut decoder,
                            &mut sink,
                            &mut is_playing,
                            &mut base_pos_ms,
                            &mut play_started_at,
                            &mut last_pos_emit,
                        );
                    } else {
                        drop(sink.take());
                        decoder = None;
                        current = None;
                        is_playing = false;
                        base_pos_ms = 0;
                        has_playback.store(false, Ordering::Relaxed);
                        clear_bands(&bands);
                        let _ = events.send(EngineEvent::Stopped);
                    }
                    restart_or_stop = true;
                    break;
                }
                LocalCmd::Prev => {
                    let pos = current
                        .as_ref()
                        .map(|t| current_pos_ms(is_playing, base_pos_ms, play_started_at, t.duration_ms))
                        .unwrap_or(0);
                    let target = if pos > 3000 {
                        current.clone()
                    } else {
                        queue.retreat(rep)
                    };
                    if let Some(t) = target {
                        sync_up_next(&queue, rep);
                        start_track(
                            t,
                            0,
                            &mut current,
                            &mut decoder,
                            &mut sink,
                            &mut is_playing,
                            &mut base_pos_ms,
                            &mut play_started_at,
                            &mut last_pos_emit,
                        );
                    }
                    restart_or_stop = true;
                    break;
                }
                LocalCmd::Seek(ms) => {
                    if let (Some(t), Some(dec)) = (current.as_ref(), decoder.as_mut()) {
                        let clamped = if t.duration_ms > 0 {
                            ms.min(t.duration_ms)
                        } else {
                            ms
                        };
                        if dec.seek(clamped).is_ok() {
                            drop(sink.take());
                            sink = Some(open_sink(&bands, &equalizer, &events));
                            set_bands_active(&bands, true);
                            base_pos_ms = clamped;
                            play_started_at = Instant::now();
                            last_pos_emit = Instant::now();
                            let _ = events.send(EngineEvent::PositionCorrection {
                                uri: t.uri.clone(),
                                position_ms: clamped,
                            });
                        }
                    }
                }
                LocalCmd::SetShuffle(on) => {
                    queue.set_shuffle(on);
                    sync_up_next(&queue, rep);
                }
                LocalCmd::SetRepeat(r) => {
                    sync_up_next(&queue, r);
                }
            }
        }
        if restart_or_stop {
            continue;
        }

        // Decode and push the next chunk to the sink.
        let Some(dec) = decoder.as_mut() else {
            is_playing = false;
            continue;
        };
        match dec.fill_chunk() {
            Ok(true) => {
                let mut samples = dec.take_chunk();
                if !samples.is_empty() {
                    let gain = volume_gain(volume.load(Ordering::Relaxed));
                    if (gain - 1.0).abs() > 1e-6 {
                        for s in &mut samples {
                            *s *= gain;
                        }
                    }
                    if let Some(s) = sink.as_mut() {
                        if let Err(e) = s.write(AudioPacket::Samples(samples), &mut converter) {
                            liblog(format!("local: sink write error: {e}"));
                        }
                    }
                }
                if last_pos_emit.elapsed() >= POSITION_TICK {
                    if let Some(t) = current.as_ref() {
                        let pos = current_pos_ms(
                            is_playing,
                            base_pos_ms,
                            play_started_at,
                            t.duration_ms,
                        );
                        let _ = events.send(EngineEvent::PositionCorrection {
                            uri: t.uri.clone(),
                            position_ms: pos,
                        });
                    }
                    last_pos_emit = Instant::now();
                }
            }
            Ok(false) => {
                // Track ended: let the sink drain its buffered tail gracefully.
                if let Some(mut s) = sink.take() {
                    let _ = s.stop();
                }
                decoder = None;
                clear_bands(&bands);
                if let Some(t) = current.as_ref() {
                    let _ = events.send(EngineEvent::EndOfTrack { uri: t.uri.clone() });
                }

                let rep = *repeat.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(next_track) = queue.advance(rep, false) {
                    sync_up_next(&queue, rep);
                    start_track(
                        next_track,
                        0,
                        &mut current,
                        &mut decoder,
                        &mut sink,
                        &mut is_playing,
                        &mut base_pos_ms,
                        &mut play_started_at,
                        &mut last_pos_emit,
                    );
                } else {
                    current = None;
                    is_playing = false;
                    base_pos_ms = 0;
                    has_playback.store(false, Ordering::Relaxed);
                    sync_up_next(&queue, rep);
                    let _ = events.send(EngineEvent::Stopped);
                }
            }
            Err(e) => {
                liblog(format!("local: decode error: {e:#}"));
                drop(sink.take());
                decoder = None;
                clear_bands(&bands);
                let rep = *repeat.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(next_track) = queue.advance(rep, true) {
                    sync_up_next(&queue, rep);
                    start_track(
                        next_track,
                        0,
                        &mut current,
                        &mut decoder,
                        &mut sink,
                        &mut is_playing,
                        &mut base_pos_ms,
                        &mut play_started_at,
                        &mut last_pos_emit,
                    );
                } else {
                    current = None;
                    is_playing = false;
                    base_pos_ms = 0;
                    has_playback.store(false, Ordering::Relaxed);
                    let _ = events.send(EngineEvent::Stopped);
                }
            }
        }
    }
}
