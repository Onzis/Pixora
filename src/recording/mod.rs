pub mod audio;
pub mod gif_encoder;
pub mod hud;
pub mod mp4_encoder;
pub mod recorder;

use crate::config::AppConfig;
use crate::image::export::{generate_pattern_filename, generate_timestamped_filename};
use crate::system::windows::PhysicalRect;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingFormat {
    Mp4,
    Gif,
}

impl RecordingFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Gif => "GIF",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingTarget {
    Region(PhysicalRect),
    /// Direct game/window capture by HWND (`0` falls back to active monitor).
    GameWindow(isize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VideoCodec {
    #[default]
    H264,
    Hevc,
    Av1,
}

impl VideoCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }

    pub fn from_config(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "hevc" | "h265" | "h.265" => Self::Hevc,
            "av1" => Self::Av1,
            _ => Self::H264,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC",
            Self::Av1 => "AV1",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RecordingConfig {
    pub bounds: PhysicalRect,
    pub target: RecordingTarget,
    pub format: RecordingFormat,
    pub codec: VideoCodec,
    pub fps: u32,
    pub capture_cursor: bool,
    pub record_system_audio: bool,
    pub record_mic: bool,
    pub output_path: PathBuf,
    pub auto_copy_file: bool,
    pub show_overlay_ui: bool,
}

/// Ensures width and height are even and at least 16px (required for H.264/HEVC/AV1 YUV 4:2:0).
pub fn normalize_recording_bounds(rect: PhysicalRect) -> PhysicalRect {
    let w = (rect.width.max(16) & !1).max(16);
    let h = (rect.height.max(16) & !1).max(16);
    PhysicalRect {
        x: rect.x,
        y: rect.y,
        width: w,
        height: h,
    }
}

/// Computes an appropriate target video bitrate (bps) for given dimensions and frame rate.
pub fn compute_video_bitrate(width: u32, height: u32, fps: u32) -> u32 {
    let pixels_per_sec = (width as u64) * (height as u64) * (fps.max(1) as u64);
    // ~0.125 bits per pixel keeps text and high-FPS gameplay sharp up to 120 FPS
    ((pixels_per_sec / 8).clamp(2_000_000, 50_000_000)) as u32
}

/// Builds a collision-free output file path inside `config.save_directory`.
pub fn build_recording_output_path(config: &AppConfig, format: RecordingFormat) -> PathBuf {
    let ext = format.extension();
    let filename = if !config.filename_pattern.trim().is_empty() {
        generate_pattern_filename(&config.filename_pattern, ext)
    } else {
        let png_name = generate_timestamped_filename(&config.filename_prefix);
        png_name.replace(".png", &format!(".{ext}"))
    };

    let mut target = config.save_directory.join(&filename);
    let mut counter = 1u32;
    let base_stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "recording".to_string());

    while target.exists() {
        target = config
            .save_directory
            .join(format!("{}_{}.{}", base_stem, counter, ext));
        counter += 1;
    }

    target
}

pub struct RecordingControllerInner {
    pub format: RecordingFormat,
    pub bounds: PhysicalRect,
    pub fps: u32,
    pub output_path: PathBuf,
    pub is_recording: AtomicBool,
    pub is_paused: AtomicBool,
    pub stop_requested: AtomicBool,
    pub cancel_requested: AtomicBool,
    pub elapsed_ms: AtomicU64,
    pub frame_count: AtomicU64,
    pub system_audio_enabled: AtomicBool,
    pub mic_enabled: AtomicBool,
    pub border_hwnd: AtomicIsize,
    pub last_error: Mutex<Option<String>>,
}

pub type RecordingController = Arc<RecordingControllerInner>;

static ACTIVE_RECORDING: Mutex<Option<RecordingController>> = Mutex::new(None);

pub fn get_active_recording() -> Option<RecordingController> {
    ACTIVE_RECORDING
        .lock()
        .ok()
        .and_then(|g| g.as_ref().cloned())
}

pub fn set_active_recording(controller: Option<RecordingController>) {
    if let Ok(mut g) = ACTIVE_RECORDING.lock() {
        *g = controller;
    }
}

pub fn is_recording_active() -> bool {
    get_active_recording()
        .map(|c| c.is_recording.load(Ordering::SeqCst))
        .unwrap_or(false)
}

pub fn stop_active_recording() -> bool {
    if let Some(ctrl) = get_active_recording() {
        ctrl.stop_requested.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

pub fn cancel_active_recording() -> bool {
    if let Some(ctrl) = get_active_recording() {
        ctrl.cancel_requested.store(true, Ordering::SeqCst);
        ctrl.stop_requested.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

pub fn toggle_pause_active_recording() -> Option<bool> {
    if let Some(ctrl) = get_active_recording() {
        let next = !ctrl.is_paused.load(Ordering::SeqCst);
        ctrl.is_paused.store(next, Ordering::SeqCst);
        Some(next)
    } else {
        None
    }
}
