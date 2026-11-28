use std::path::PathBuf;

pub const EMBEDDED_SCREENFX_MP3: &[u8] = include_bytes!("../../assets/sounds/ScreenFX.mp3");

pub fn get_or_extract_sound_path() -> Option<PathBuf> {
    // 1. Check custom path from user / config
    let user_path = PathBuf::from(r"C:\Users\Admin\Music\ScreenFX.mp3");
    if user_path.exists() {
        return Some(user_path);
    }

    // 2. Check next to executable or in assets/sounds
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let next_to_exe = parent.join("ScreenFX.mp3");
            if next_to_exe.exists() {
                return Some(next_to_exe);
            }
            let assets_sound = parent.join("assets").join("sounds").join("ScreenFX.mp3");
            if assets_sound.exists() {
                return Some(assets_sound);
            }
        }
    }

    // 3. Extract embedded sound to Pixora cache / temp dir
    let cache_dir = dirs::config_dir()
        .map(|p| p.join("Pixora"))
        .unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&cache_dir);
    let cache_file = cache_dir.join("ScreenFX.mp3");

    if !cache_file.exists() || std::fs::metadata(&cache_file).map(|m| m.len()).unwrap_or(0) == 0 {
        let _ = std::fs::write(&cache_file, EMBEDDED_SCREENFX_MP3);
    }

    if cache_file.exists() {
        Some(cache_file)
    } else {
        None
    }
}

#[cfg(windows)]
mod win_audio {
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn mciSendStringW(
            lpszCommand: *const u16,
            lpszReturnString: *mut u16,
            cchReturn: u32,
            hwndCallback: *mut std::ffi::c_void,
        ) -> u32;
    }

    static SFX_ALIAS_SEQ: AtomicU32 = AtomicU32::new(1);

    fn send_mci(cmd: &str) -> u32 {
        let mut wide: Vec<u16> = cmd.encode_utf16().collect();
        wide.push(0);
        unsafe { mciSendStringW(wide.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut()) }
    }

    pub fn play_file_wait(path: &Path) {
        let id = SFX_ALIAS_SEQ.fetch_add(1, Ordering::Relaxed);
        let alias = format!("pixora_sfx_{}", id);
        let path_str = path.to_string_lossy();
        let open_cmd = format!("open \"{}\" type mpegvideo alias {}", path_str, alias);
        if send_mci(&open_cmd) == 0 {
            let play_cmd = format!("play {} from 0 wait", alias);
            let _ = send_mci(&play_cmd);
            let close_cmd = format!("close {}", alias);
            let _ = send_mci(&close_cmd);
        }
    }
}

static SFX_PLAYING_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Returns `true` while Pixora's own shutter SFX is actively playing (plus mixer tail),
/// so WASAPI loopback capture can mute system audio and keep the shutter off recordings.
pub fn is_capture_sound_playing() -> bool {
    SFX_PLAYING_COUNT.load(std::sync::atomic::Ordering::SeqCst) > 0
}

pub fn play_capture_sound() {
    struct SfxGuard;
    impl Drop for SfxGuard {
        fn drop(&mut self) {
            SFX_PLAYING_COUNT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    SFX_PLAYING_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::thread::spawn(|| {
        let _guard = SfxGuard;
        if let Some(sound_path) = get_or_extract_sound_path() {
            #[cfg(windows)]
            {
                win_audio::play_file_wait(&sound_path);
                // Allow Windows WASAPI loopback buffer to flush the final SFX samples
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
        }
    });
}
