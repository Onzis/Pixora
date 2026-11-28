use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;

pub const TARGET_SAMPLE_RATE: u32 = 48_000;
pub const TARGET_CHANNELS: u16 = 2;

#[derive(Clone, Debug)]
pub struct AudioChunk {
    pub timestamp_hns: i64,
    pub pcm16_stereo: Vec<u8>,
}

/// Converts interleaved f32 or i16 audio samples of `src_channels` and `src_rate` into interleaved stereo f32 at 48kHz.
pub fn resample_to_stereo_48k(
    raw_bytes: &[u8],
    frames: usize,
    src_channels: u16,
    bits_per_sample: u16,
    is_float: bool,
    src_rate: u32,
) -> Vec<f32> {
    if frames == 0 || src_channels == 0 || src_rate == 0 {
        return Vec::new();
    }

    let ch = src_channels as usize;
    let mut stereo_src = Vec::with_capacity(frames * 2);

    if is_float && bits_per_sample == 32 {
        for f in 0..frames {
            let base = f * ch * 4;
            if base + 4 > raw_bytes.len() {
                break;
            }
            let l = f32::from_le_bytes(raw_bytes[base..base + 4].try_into().unwrap_or([0; 4]));
            let r = if ch >= 2 && base + 8 <= raw_bytes.len() {
                f32::from_le_bytes(raw_bytes[base + 4..base + 8].try_into().unwrap_or([0; 4]))
            } else {
                l
            };
            stereo_src.push(l);
            stereo_src.push(r);
        }
    } else if !is_float && bits_per_sample == 16 {
        for f in 0..frames {
            let base = f * ch * 2;
            if base + 2 > raw_bytes.len() {
                break;
            }
            let l = i16::from_le_bytes(raw_bytes[base..base + 2].try_into().unwrap_or([0; 2]))
                as f32
                / 32768.0;
            let r = if ch >= 2 && base + 4 <= raw_bytes.len() {
                i16::from_le_bytes(raw_bytes[base + 2..base + 4].try_into().unwrap_or([0; 2]))
                    as f32
                    / 32768.0
            } else {
                l
            };
            stereo_src.push(l);
            stereo_src.push(r);
        }
    } else {
        return Vec::new();
    }

    let in_frames = stereo_src.len() / 2;
    if in_frames == 0 {
        return Vec::new();
    }

    if src_rate == TARGET_SAMPLE_RATE {
        return stereo_src;
    }

    let out_frames = ((in_frames as u64 * TARGET_SAMPLE_RATE as u64) / src_rate as u64).max(1) as usize;
    let mut out = Vec::with_capacity(out_frames * 2);
    let ratio = (in_frames - 1) as f64 / out_frames.max(1) as f64;

    for i in 0..out_frames {
        let pos = i as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(in_frames - 1);
        let idx1 = (idx0 + 1).min(in_frames - 1);
        let frac = (pos - idx0 as f64) as f32;

        let l = stereo_src[idx0 * 2] * (1.0 - frac) + stereo_src[idx1 * 2] * frac;
        let r = stereo_src[idx0 * 2 + 1] * (1.0 - frac) + stereo_src[idx1 * 2 + 1] * frac;
        out.push(l);
        out.push(r);
    }

    out
}

/// Mixes two stereo f32 buffers and converts the result to interleaved signed 16-bit PCM bytes.
pub fn mix_stereo_f32_to_pcm16(sys: &[f32], mic: &[f32], len_samples: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(len_samples * 2);
    for i in 0..len_samples {
        let s = sys.get(i).copied().unwrap_or(0.0);
        let m = mic.get(i).copied().unwrap_or(0.0);
        let mixed = (s + m).clamp(-1.0, 1.0);
        let sample = (mixed * 32767.0).round() as i16;
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

pub struct WasapiAudioHandle {
    thread: Option<JoinHandle<()>>,
}

impl WasapiAudioHandle {
    pub fn join(mut self) {
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(windows)]
struct WasapiEndpoint {
    client: windows::Win32::Media::Audio::IAudioClient,
    capture: windows::Win32::Media::Audio::IAudioCaptureClient,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    is_float: bool,
    process_excluded: bool,
}

#[cfg(windows)]
mod process_loopback {
    use windows::Win32::Media::Audio::{
        IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
        IActivateAudioInterfaceCompletionHandler_Impl,
    };
    use windows::Win32::System::Com::{IAgileObject, IAgileObject_Impl};

    #[windows::core::implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    pub struct AudioActivationCompletion {
        pub done_tx: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }

    impl IActivateAudioInterfaceCompletionHandler_Impl for AudioActivationCompletion_Impl {
        fn ActivateCompleted(
            &self,
            _activateoperation: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
        ) -> windows::core::Result<()> {
            if let Ok(mut guard) = self.done_tx.lock() {
                if let Some(tx) = guard.take() {
                    let _ = tx.send(());
                }
            }
            Ok(())
        }
    }

    impl IAgileObject_Impl for AudioActivationCompletion_Impl {}
}

/// Opens a WASAPI process-loopback stream on Windows 10 Build 20348+ / Windows 11 that
/// captures all system audio except Pixora's own process tree, keeping shutter/UI SFX out of recordings
/// without interrupting game audio.
#[cfg(windows)]
unsafe fn open_process_loopback_excluding_self() -> Option<WasapiEndpoint> {
    use std::sync::mpsc::channel;
    use std::time::Duration;
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK, ActivateAudioInterfaceAsync, IActivateAudioInterfaceCompletionHandler,
        IAudioCaptureClient, IAudioClient, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
    };
    use windows::Win32::System::Com::BLOB;
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Variant::VT_BLOB;

    unsafe {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            ..Default::default()
        };
        params.Anonymous.ProcessLoopbackParams = AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
            TargetProcessId: std::process::id(),
            ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        };

        let blob_size = std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>();
        let blob_ptr = windows::Win32::System::Com::CoTaskMemAlloc(blob_size) as *mut AUDIOCLIENT_ACTIVATION_PARAMS;
        if blob_ptr.is_null() {
            return None;
        }
        std::ptr::write(blob_ptr, params);

        let mut propvar = PROPVARIANT::default();
        propvar.Anonymous.Anonymous = core::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
            vt: VT_BLOB,
            wReserved1: 0,
            wReserved2: 0,
            wReserved3: 0,
            Anonymous: PROPVARIANT_0_0_0 {
                blob: BLOB {
                    cbSize: blob_size as u32,
                    pBlobData: blob_ptr as *mut u8,
                },
            },
        });

        let (tx, rx) = channel::<()>();
        let handler: IActivateAudioInterfaceCompletionHandler =
            process_loopback::AudioActivationCompletion {
                done_tx: std::sync::Mutex::new(Some(tx)),
            }
            .into();

        let op = match ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&propvar),
            &handler,
        ) {
            Ok(op) => op,
            Err(_) => {
                windows::Win32::System::Com::CoTaskMemFree(Some(blob_ptr as *const _));
                return None;
            }
        };

        if rx.recv_timeout(Duration::from_millis(1500)).is_err() {
            return None;
        }

        let mut hr = windows::core::HRESULT(0);
        let mut unk: Option<windows::core::IUnknown> = None;
        op.GetActivateResult(&mut hr, &mut unk).ok()?;
        hr.ok().ok()?;
        let client: IAudioClient = unk?.cast().ok()?;

        const WAVE_FORMAT_PCM: u16 = 1;
        const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

        for (fmt_tag, bits, is_float) in [
            (WAVE_FORMAT_IEEE_FLOAT, 32u16, true),
            (WAVE_FORMAT_PCM, 16u16, false),
        ] {
            let block_align = TARGET_CHANNELS * (bits / 8);
            let wfx = WAVEFORMATEX {
                wFormatTag: fmt_tag,
                nChannels: TARGET_CHANNELS,
                nSamplesPerSec: TARGET_SAMPLE_RATE,
                nAvgBytesPerSec: TARGET_SAMPLE_RATE * (block_align as u32),
                nBlockAlign: block_align,
                wBitsPerSample: bits,
                cbSize: 0,
            };

            if client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    0,
                    0,
                    &wfx,
                    None,
                )
                .is_ok()
            {
                if let Ok(capture) = client.GetService::<IAudioCaptureClient>() {
                    if client.Start().is_ok() {
                        return Some(WasapiEndpoint {
                            client,
                            capture,
                            channels: TARGET_CHANNELS,
                            sample_rate: TARGET_SAMPLE_RATE,
                            bits_per_sample: bits,
                            is_float,
                            process_excluded: true,
                        });
                    }
                }
            }
        }
    }

    None
}

#[cfg(windows)]
pub fn try_open_self_excluded_loopback_for_test() -> bool {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res = open_process_loopback_excluding_self();
        let ok = res
            .as_ref()
            .map(|ep| ep.process_excluded)
            .unwrap_or(false);
        if let Some(ep) = res {
            let _ = ep.client.Stop();
        }
        if hr.is_ok() {
            CoUninitialize();
        }
        ok
    }
}

#[cfg(windows)]
unsafe fn open_wasapi_endpoint(is_loopback: bool) -> Option<WasapiEndpoint> {
    use windows::Win32::Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, IAudioCaptureClient,
        IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
        WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

    unsafe {
        if is_loopback {
            if let Some(ep) = open_process_loopback_excluding_self() {
                return Some(ep);
            }
        }

        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;

        let data_flow = if is_loopback { eRender } else { eCapture };
        let device = enumerator.GetDefaultAudioEndpoint(data_flow, eConsole).ok()?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).ok()?;
        let mix_fmt_ptr = client.GetMixFormat().ok()?;
        if mix_fmt_ptr.is_null() {
            return None;
        }

        let wfx = *mix_fmt_ptr;
        let channels = wfx.nChannels;
        let sample_rate = wfx.nSamplesPerSec;
        let bits_per_sample = wfx.wBitsPerSample;

        const WAVE_FORMAT_PCM: u16 = 1;
        const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
        const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

        let is_float = if wfx.wFormatTag == WAVE_FORMAT_IEEE_FLOAT {
            true
        } else if wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE {
            let ext = &*(mix_fmt_ptr as *const WAVEFORMATEXTENSIBLE);
            // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT starts with 0x00000003
            let sub_data1 = ext.SubFormat.data1;
            sub_data1 == 3
        } else {
            let _ = WAVE_FORMAT_PCM;
            false
        };

        let flags = if is_loopback {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };

        // 100ms buffer duration in 100ns units
        if client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                1_000_000,
                0,
                mix_fmt_ptr as *const WAVEFORMATEX,
                None,
            )
            .is_err()
        {
            windows::Win32::System::Com::CoTaskMemFree(Some(mix_fmt_ptr as *const _));
            return None;
        }

        windows::Win32::System::Com::CoTaskMemFree(Some(mix_fmt_ptr as *const _));

        let capture: IAudioCaptureClient = client.GetService().ok()?;
        if client.Start().is_err() {
            return None;
        }

        Some(WasapiEndpoint {
            client,
            capture,
            channels,
            sample_rate,
            bits_per_sample,
            is_float,
            process_excluded: false,
        })
    }
}

#[cfg(windows)]
unsafe fn drain_wasapi_endpoint(ep: &WasapiEndpoint, enabled: bool) -> Vec<f32> {
    use windows::Win32::Media::Audio::AUDCLNT_BUFFERFLAGS_SILENT;

    let mut out = Vec::new();
    let bytes_per_frame = (ep.channels as usize) * ((ep.bits_per_sample as usize) / 8);
    if bytes_per_frame == 0 {
        return out;
    }

    unsafe {
        while let Ok(pkt_frames) = ep.capture.GetNextPacketSize() {
            if pkt_frames == 0 {
                break;
            }
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut num_frames: u32 = 0;
            let mut flags: u32 = 0;
            if ep
                .capture
                .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                .is_err()
            {
                break;
            }

            if enabled && num_frames > 0 {
                let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                if is_silent || data_ptr.is_null() {
                    let target_frames = ((num_frames as u64 * TARGET_SAMPLE_RATE as u64)
                        / ep.sample_rate.max(1) as u64)
                        .max(1) as usize;
                    out.resize(out.len() + target_frames * 2, 0.0);
                } else {
                    let slice = std::slice::from_raw_parts(
                        data_ptr,
                        (num_frames as usize) * bytes_per_frame,
                    );
                    let resampled = resample_to_stereo_48k(
                        slice,
                        num_frames as usize,
                        ep.channels,
                        ep.bits_per_sample,
                        ep.is_float,
                        ep.sample_rate,
                    );
                    out.extend_from_slice(&resampled);
                }
            }

            let _ = ep.capture.ReleaseBuffer(num_frames);
        }
    }

    out
}

#[cfg(windows)]
pub fn start_wasapi_capture(
    tx: Sender<AudioChunk>,
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    sys_enabled: Arc<AtomicBool>,
    mic_enabled: Arc<AtomicBool>,
) -> WasapiAudioHandle {
    let handle = std::thread::spawn(move || {
        use std::time::Duration;
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }

        let sys_ep = unsafe { open_wasapi_endpoint(true) };
        let mic_ep = unsafe { open_wasapi_endpoint(false) };

        if sys_ep.is_none() && mic_ep.is_none() {
            unsafe { CoUninitialize() };
            return;
        }

        // 20ms stereo frames = 960 frames * 2 samples = 1920 f32 samples
        const CHUNK_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize / 50) * 2;
        const CHUNK_HNS: i64 = 200_000; // 20ms in 100ns units

        let mut sys_buf: Vec<f32> = Vec::new();
        let mut mic_buf: Vec<f32> = Vec::new();
        let mut timestamp_hns: i64 = 0;

        let sys_excluded = sys_ep.as_ref().map(|e| e.process_excluded).unwrap_or(false);

        while !stop_flag.load(Ordering::SeqCst) {
            let paused = paused_flag.load(Ordering::SeqCst);
            let sfx_suppress = !sys_excluded && crate::system::sound::is_capture_sound_playing();
            let want_sys = !paused && !sfx_suppress && sys_enabled.load(Ordering::SeqCst);
            let want_mic = !paused && mic_enabled.load(Ordering::SeqCst);

            if let Some(ref ep) = sys_ep {
                let captured = unsafe { drain_wasapi_endpoint(ep, want_sys) };
                if want_sys {
                    sys_buf.extend_from_slice(&captured);
                } else {
                    sys_buf.clear();
                }
            }

            if let Some(ref ep) = mic_ep {
                let captured = unsafe { drain_wasapi_endpoint(ep, want_mic) };
                if want_mic {
                    mic_buf.extend_from_slice(&captured);
                } else {
                    mic_buf.clear();
                }
            }

            if paused {
                std::thread::sleep(Duration::from_millis(15));
                continue;
            }

            let sys_avail = if want_sys && sys_ep.is_some() {
                sys_buf.len()
            } else {
                0
            };
            let mic_avail = if want_mic && mic_ep.is_some() {
                mic_buf.len()
            } else {
                0
            };

            let ready_len = sys_avail.max(mic_avail);
            if ready_len >= CHUNK_SAMPLES {
                let sys_take = CHUNK_SAMPLES.min(sys_buf.len());
                let mic_take = CHUNK_SAMPLES.min(mic_buf.len());
                let pcm16 = mix_stereo_f32_to_pcm16(
                    &sys_buf[..sys_take],
                    &mic_buf[..mic_take],
                    CHUNK_SAMPLES,
                );
                if sys_take > 0 {
                    sys_buf.drain(..sys_take);
                }
                if mic_take > 0 {
                    mic_buf.drain(..mic_take);
                }
                if tx
                    .send(AudioChunk {
                        timestamp_hns,
                        pcm16_stereo: pcm16,
                    })
                    .is_err()
                {
                    break;
                }
                timestamp_hns += CHUNK_HNS;
            } else if !want_sys && !want_mic {
                // Keep AAC clock aligned with silence while both audio sources are muted
                let silence = vec![0u8; CHUNK_SAMPLES * 2];
                if tx
                    .send(AudioChunk {
                        timestamp_hns,
                        pcm16_stereo: silence,
                    })
                    .is_err()
                {
                    break;
                }
                timestamp_hns += CHUNK_HNS;
                std::thread::sleep(Duration::from_millis(20));
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        if let Some(ep) = sys_ep {
            unsafe {
                let _ = ep.client.Stop();
            }
        }
        if let Some(ep) = mic_ep {
            unsafe {
                let _ = ep.client.Stop();
            }
        }

        unsafe { CoUninitialize() };
    });

    WasapiAudioHandle {
        thread: Some(handle),
    }
}

#[cfg(not(windows))]
pub fn start_wasapi_capture(
    _tx: Sender<AudioChunk>,
    _stop_flag: Arc<AtomicBool>,
    _paused_flag: Arc<AtomicBool>,
    _sys_enabled: Arc<AtomicBool>,
    _mic_enabled: Arc<AtomicBool>,
) -> WasapiAudioHandle {
    WasapiAudioHandle { thread: None }
}
