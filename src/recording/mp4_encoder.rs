use crate::recording::{VideoCodec, compute_video_bitrate};
use std::path::Path;

#[cfg(windows)]
pub struct Mp4StreamEncoder {
    writer: windows::Win32::Media::MediaFoundation::IMFSinkWriter,
    video_stream_index: u32,
    audio_stream_index: Option<u32>,
    width: u32,
    height: u32,
    fps: u32,
    codec: VideoCodec,
    _mf_guard: MfGuard,
}

#[cfg(windows)]
struct MfGuard;

#[cfg(windows)]
impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Media::MediaFoundation::MFShutdown();
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DetectedEncoders {
    pub hardware_names: Vec<String>,
    pub has_hw_h264: bool,
    pub has_hw_hevc: bool,
    pub has_hw_av1: bool,
}

/// Converts a top-down BGRA image (`width x height`, even dimensions) into packed NV12 bytes
/// (full-res Y plane followed by interleaved 2x2 subsampled UV plane, limited-range BT.601).
pub fn bgra_to_nv12(bgra: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = (width & !1) as usize;
    let h = (height & !1) as usize;
    let y_len = w * h;
    let uv_len = y_len / 2;
    let mut nv12 = vec![0u8; y_len + uv_len];
    if w == 0 || h == 0 || bgra.len() < y_len * 4 {
        return nv12;
    }

    for row in 0..h {
        let src_row = row * w * 4;
        let y_row = row * w;
        for col in 0..w {
            let s = src_row + col * 4;
            let b = bgra[s] as i32;
            let g = bgra[s + 1] as i32;
            let r = bgra[s + 2] as i32;
            let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            nv12[y_row + col] = y.clamp(0, 255) as u8;
        }
    }

    for row in (0..h).step_by(2) {
        let r0 = row * w * 4;
        let r1 = (row + 1) * w * 4;
        let uv_row = y_len + (row / 2) * w;
        for col in (0..w).step_by(2) {
            let p00 = r0 + col * 4;
            let p01 = p00 + 4;
            let p10 = r1 + col * 4;
            let p11 = p10 + 4;

            let b = (bgra[p00] as i32 + bgra[p01] as i32 + bgra[p10] as i32 + bgra[p11] as i32) >> 2;
            let g = (bgra[p00 + 1] as i32 + bgra[p01 + 1] as i32 + bgra[p10 + 1] as i32 + bgra[p11 + 1] as i32) >> 2;
            let r = (bgra[p00 + 2] as i32 + bgra[p01 + 2] as i32 + bgra[p10 + 2] as i32 + bgra[p11 + 2] as i32) >> 2;

            let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
            let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
            nv12[uv_row + col] = u.clamp(0, 255) as u8;
            nv12[uv_row + col + 1] = v.clamp(0, 255) as u8;
        }
    }

    nv12
}

#[cfg(windows)]
fn enum_hw_encoders_for_subtype(subtype: &windows::core::GUID) -> Vec<String> {
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, MFTEnumEx, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT,
        MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_FRIENDLY_NAME_Attribute,
        MFT_REGISTER_TYPE_INFO, MFMediaType_Video,
    };
    use windows::Win32::System::Com::CoTaskMemFree;

    let mut names = Vec::new();
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: *subtype,
    };
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;

    unsafe {
        let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        if MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&out_info),
            &mut activates_ptr,
            &mut count,
        )
        .is_ok()
            && !activates_ptr.is_null()
        {
            let slice = std::slice::from_raw_parts_mut(activates_ptr, count as usize);
            for slot in slice.iter_mut() {
                if let Some(act) = slot.take() {
                    let mut pwstr = windows::core::PWSTR::null();
                    let mut cch: u32 = 0;
                    if act
                        .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pwstr, &mut cch)
                        .is_ok()
                        && !pwstr.0.is_null()
                    {
                        if let Ok(s) = pwstr.to_string() {
                            if !s.trim().is_empty() {
                                names.push(s);
                            }
                        }
                        CoTaskMemFree(Some(pwstr.0 as *const _));
                    }
                }
            }
            CoTaskMemFree(Some(activates_ptr as *const _));
        }
    }
    names
}

#[cfg(windows)]
pub fn detect_video_encoders() -> DetectedEncoders {
    use windows::Win32::Media::MediaFoundation::{
        MFSTARTUP_LITE, MFShutdown, MFStartup, MFVideoFormat_AV1, MFVideoFormat_H264,
        MFVideoFormat_HEVC, MF_VERSION,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_LITE).is_err() {
            return DetectedEncoders::default();
        }
    }

    let h264 = enum_hw_encoders_for_subtype(&MFVideoFormat_H264);
    let hevc = enum_hw_encoders_for_subtype(&MFVideoFormat_HEVC);
    let av1 = enum_hw_encoders_for_subtype(&MFVideoFormat_AV1);

    unsafe {
        let _ = MFShutdown();
    }

    let mut hardware_names = Vec::new();
    for n in h264.iter().chain(hevc.iter()).chain(av1.iter()) {
        if !hardware_names.contains(n) {
            hardware_names.push(n.clone());
        }
    }

    DetectedEncoders {
        hardware_names,
        has_hw_h264: !h264.is_empty(),
        has_hw_hevc: !hevc.is_empty(),
        has_hw_av1: !av1.is_empty(),
    }
}

#[cfg(not(windows))]
pub fn detect_video_encoders() -> DetectedEncoders {
    DetectedEncoders::default()
}

#[cfg(windows)]
impl Mp4StreamEncoder {
    pub fn new(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        enable_audio: bool,
    ) -> Result<Self, String> {
        Self::new_with_codec(path, width, height, fps, enable_audio, VideoCodec::H264)
    }

    pub fn new_with_codec(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        enable_audio: bool,
        codec: VideoCodec,
    ) -> Result<Self, String> {
        use windows::Win32::Media::MediaFoundation::{MFSTARTUP_FULL, MFStartup, MF_VERSION};
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

        let w = (width.max(16) & !1).max(16);
        let h = (height.max(16) & !1).max(16);
        let fps = fps.clamp(1, 120);

        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)
                .map_err(|e| format!("MFStartup failed: {}", e))?;
        }
        let mf_guard = MfGuard;

        // Try hardware acceleration (AMD AMF / NVENC / Intel QSV) first, then Windows MFT fallback
        let mut attempts = vec![(codec, true), (codec, false)];
        if codec != VideoCodec::H264 {
            attempts.push((VideoCodec::H264, true));
            attempts.push((VideoCodec::H264, false));
        }

        let mut last_err = String::from("No compatible Media Foundation video encoder available");
        for &(try_codec, use_hw) in &attempts {
            match Self::try_open_writer(path, w, h, fps, enable_audio, try_codec, use_hw) {
                Ok((writer, video_stream_index, audio_stream_index)) => {
                    return Ok(Self {
                        writer,
                        video_stream_index,
                        audio_stream_index,
                        width: w,
                        height: h,
                        fps,
                        codec: try_codec,
                        _mf_guard: mf_guard,
                    });
                }
                Err(err) => {
                    let _ = std::fs::remove_file(path);
                    last_err = err;
                }
            }
        }

        Err(last_err)
    }

    fn try_open_writer(
        path: &Path,
        w: u32,
        h: u32,
        fps: u32,
        enable_audio: bool,
        codec: VideoCodec,
        enable_hardware: bool,
    ) -> Result<
        (
            windows::Win32::Media::MediaFoundation::IMFSinkWriter,
            u32,
            Option<u32>,
        ),
        String,
    > {
        use windows::core::HSTRING;
        use windows::Win32::Media::MediaFoundation::{
            IMFAttributes, IMFMediaType, IMFSinkWriter, MFAudioFormat_AAC, MFAudioFormat_PCM,
            MFCreateAttributes, MFCreateMediaType, MFCreateSinkWriterFromURL, MFMediaType_Audio,
            MFMediaType_Video, MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
            MFVideoFormat_NV12, MF_MT_ALL_SAMPLES_INDEPENDENT, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
            MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
            MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
            MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
            MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING,
        };

        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)
                .map_err(|e| format!("MFCreateAttributes failed: {}", e))?;
            if let Some(ref a) = attrs {
                let _ = a.SetUINT32(
                    &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
                    u32::from(enable_hardware),
                );
                let _ = a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
            }

            let url = HSTRING::from(path.as_os_str());
            let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(&url, None, attrs.as_ref())
                .map_err(|e| format!("MFCreateSinkWriterFromURL failed: {}", e))?;

            let pack_u64 = |hi: u32, lo: u32| -> u64 { ((hi as u64) << 32) | (lo as u64) };

            let (subtype, bitrate_scale, profile) = match codec {
                VideoCodec::H264 => (MFVideoFormat_H264, 1.0f32, Some(100u32)),
                VideoCodec::Hevc => (MFVideoFormat_HEVC, 0.75f32, Some(1u32)),
                VideoCodec::Av1 => (MFVideoFormat_AV1, 0.65f32, None),
            };

            let out_video: IMFMediaType = MFCreateMediaType()
                .map_err(|e| format!("MFCreateMediaType (video out) failed: {}", e))?;
            out_video
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("Set major video type: {}", e))?;
            out_video
                .SetGUID(&MF_MT_SUBTYPE, &subtype)
                .map_err(|e| format!("Set {} subtype: {}", codec.label(), e))?;
            let bitrate = ((compute_video_bitrate(w, h, fps) as f32) * bitrate_scale)
                .round()
                .clamp(2_000_000.0, 50_000_000.0) as u32;
            out_video
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| format!("Set bitrate: {}", e))?;
            out_video
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2) // MFVideoInterlace_Progressive
                .map_err(|e| format!("Set interlace mode: {}", e))?;
            out_video
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(w, h))
                .map_err(|e| format!("Set frame size: {}", e))?;
            out_video
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("Set frame rate: {}", e))?;
            out_video
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("Set PAR: {}", e))?;
            if let Some(p) = profile {
                let _ = out_video.SetUINT32(&MF_MT_MPEG2_PROFILE, p);
            }

            let video_stream_index = writer
                .AddStream(&out_video)
                .map_err(|e| format!("AddStream({}) failed: {}", codec.label(), e))?;

            // Native NV12 input avoids extra RGB->YUV MFT overhead across AMD/NVIDIA/Intel/CPU encoders
            let in_video: IMFMediaType = MFCreateMediaType()
                .map_err(|e| format!("MFCreateMediaType (video in) failed: {}", e))?;
            in_video
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("Set input major video: {}", e))?;
            in_video
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| format!("Set input NV12: {}", e))?;
            in_video
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| format!("Set input interlace: {}", e))?;
            in_video
                .SetUINT32(&MF_MT_DEFAULT_STRIDE, w)
                .map_err(|e| format!("Set input stride: {}", e))?;
            in_video
                .SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)
                .map_err(|e| format!("Set independent samples: {}", e))?;
            in_video
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(w, h))
                .map_err(|e| format!("Set input frame size: {}", e))?;
            in_video
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
                .map_err(|e| format!("Set input frame rate: {}", e))?;
            in_video
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
                .map_err(|e| format!("Set input PAR: {}", e))?;

            writer
                .SetInputMediaType(video_stream_index, &in_video, None)
                .map_err(|e| format!("SetInputMediaType({}) failed: {}", codec.label(), e))?;

            let audio_stream_index = if enable_audio {
                let out_audio: IMFMediaType = MFCreateMediaType()
                    .map_err(|e| format!("MFCreateMediaType (audio out) failed: {}", e))?;
                let _ = out_audio.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                let _ = out_audio.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC);
                let _ = out_audio.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                let _ = out_audio.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000);
                let _ = out_audio.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2);
                let _ = out_audio.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000); // 192 kbps

                let stream_idx = writer
                    .AddStream(&out_audio)
                    .map_err(|e| format!("AddStream(AAC) failed: {}", e))?;

                let in_audio: IMFMediaType = MFCreateMediaType()
                    .map_err(|e| format!("MFCreateMediaType (audio in) failed: {}", e))?;
                let _ = in_audio.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                let _ = in_audio.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
                let _ = in_audio.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                let _ = in_audio.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000);
                let _ = in_audio.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2);
                let _ = in_audio.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4);
                let _ = in_audio.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192_000);
                let _ = in_audio.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1);

                writer
                    .SetInputMediaType(stream_idx, &in_audio, None)
                    .map_err(|e| format!("SetInputMediaType(audio) failed: {}", e))?;

                Some(stream_idx)
            } else {
                None
            };

            writer
                .BeginWriting()
                .map_err(|e| format!("IMFSinkWriter::BeginWriting failed: {}", e))?;

            Ok((writer, video_stream_index, audio_stream_index))
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    /// Converts top-down BGRA (`>= width * height * 4` bytes) to NV12 and writes it at `timestamp_hns`.
    pub fn write_video_frame(
        &self,
        bgra: &[u8],
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), String> {
        use windows::Win32::Media::MediaFoundation::{
            IMFMediaBuffer, IMFSample, MFCreateMemoryBuffer, MFCreateSample,
        };

        let expected_bgra = (self.width * self.height * 4) as usize;
        if bgra.len() < expected_bgra {
            return Err(format!(
                "Video frame too small: got {}, expected {}",
                bgra.len(),
                expected_bgra
            ));
        }

        let nv12 = bgra_to_nv12(&bgra[..expected_bgra], self.width, self.height);
        let nv12_len = nv12.len();

        unsafe {
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(nv12_len as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer failed: {}", e))?;
            let mut dst_ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut dst_ptr, None, None)
                .map_err(|e| format!("IMFMediaBuffer::Lock failed: {}", e))?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), dst_ptr, nv12_len);
            let _ = buffer.Unlock();
            buffer
                .SetCurrentLength(nv12_len as u32)
                .map_err(|e| format!("SetCurrentLength failed: {}", e))?;

            let sample: IMFSample =
                MFCreateSample().map_err(|e| format!("MFCreateSample failed: {}", e))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("AddBuffer failed: {}", e))?;
            sample
                .SetSampleTime(timestamp_hns)
                .map_err(|e| format!("SetSampleTime failed: {}", e))?;
            sample
                .SetSampleDuration(duration_hns.max(10_000))
                .map_err(|e| format!("SetSampleDuration failed: {}", e))?;

            self.writer
                .WriteSample(self.video_stream_index, &sample)
                .map_err(|e| format!("WriteSample(video) failed: {}", e))
        }
    }

    /// Writes an interleaved stereo 48kHz 16-bit PCM audio chunk.
    pub fn write_audio_pcm16(&self, pcm16: &[u8], timestamp_hns: i64) -> Result<(), String> {
        use windows::Win32::Media::MediaFoundation::{
            IMFMediaBuffer, IMFSample, MFCreateMemoryBuffer, MFCreateSample,
        };

        let Some(stream_idx) = self.audio_stream_index else {
            return Ok(());
        };
        if pcm16.is_empty() {
            return Ok(());
        }

        let frames = pcm16.len() as i64 / 4;
        let duration_hns = (frames * 10_000_000) / 48_000;

        unsafe {
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(pcm16.len() as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer(audio) failed: {}", e))?;
            let mut dst_ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut dst_ptr, None, None)
                .map_err(|e| format!("IMFMediaBuffer::Lock(audio) failed: {}", e))?;
            std::ptr::copy_nonoverlapping(pcm16.as_ptr(), dst_ptr, pcm16.len());
            let _ = buffer.Unlock();
            let _ = buffer.SetCurrentLength(pcm16.len() as u32);

            let sample: IMFSample =
                MFCreateSample().map_err(|e| format!("MFCreateSample(audio) failed: {}", e))?;
            let _ = sample.AddBuffer(&buffer);
            let _ = sample.SetSampleTime(timestamp_hns);
            let _ = sample.SetSampleDuration(duration_hns.max(1));

            self.writer
                .WriteSample(stream_idx, &sample)
                .map_err(|e| format!("WriteSample(audio) failed: {}", e))
        }
    }

    pub fn finalize(&self) -> Result<(), String> {
        unsafe {
            self.writer
                .Finalize()
                .map_err(|e| format!("IMFSinkWriter::Finalize failed: {}", e))
        }
    }
}
