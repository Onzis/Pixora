use crate::recording::compute_video_bitrate;
use std::path::Path;

#[cfg(windows)]
pub struct Mp4StreamEncoder {
    writer: windows::Win32::Media::MediaFoundation::IMFSinkWriter,
    video_stream_index: u32,
    audio_stream_index: Option<u32>,
    width: u32,
    height: u32,
    fps: u32,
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

#[cfg(windows)]
impl Mp4StreamEncoder {
    pub fn new(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        enable_audio: bool,
    ) -> Result<Self, String> {
        use windows::core::{GUID, HSTRING};
        use windows::Win32::Media::MediaFoundation::{
            IMFAttributes, IMFMediaType, IMFSinkWriter, MFAudioFormat_AAC, MFAudioFormat_PCM,
            MFCreateAttributes, MFCreateMediaType, MFCreateSinkWriterFromURL,
            MFMediaType_Audio, MFMediaType_Video, MFSTARTUP_FULL, MFStartup,
            MFVideoFormat_H264, MFVideoFormat_RGB32, MF_MT_ALL_SAMPLES_INDEPENDENT,
            MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
            MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
            MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
            MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
            MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
            MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING,
            MF_VERSION,
        };
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

        let w = (width.max(16) & !1).max(16);
        let h = (height.max(16) & !1).max(16);
        let fps = fps.max(1);

        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)
                .map_err(|e| format!("MFStartup failed: {}", e))?;
        }
        let mf_guard = MfGuard;

        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)
                .map_err(|e| format!("MFCreateAttributes failed: {}", e))?;
            if let Some(ref a) = attrs {
                let _ = a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
                let _ = a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
            }

            let url = HSTRING::from(path.as_os_str());
            let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(&url, None, attrs.as_ref())
                .map_err(|e| format!("MFCreateSinkWriterFromURL failed: {}", e))?;

            let pack_u64 = |hi: u32, lo: u32| -> u64 { ((hi as u64) << 32) | (lo as u64) };

            // --- Video output stream (H.264) ---
            let out_video: IMFMediaType = MFCreateMediaType()
                .map_err(|e| format!("MFCreateMediaType (video out) failed: {}", e))?;
            out_video
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("Set major video type: {}", e))?;
            out_video
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| format!("Set H264 subtype: {}", e))?;
            let bitrate = compute_video_bitrate(w, h, fps);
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
            let _ = out_video.SetUINT32(&MF_MT_MPEG2_PROFILE, 77); // eAVEncH264VProfile_Main

            let video_stream_index = writer
                .AddStream(&out_video)
                .map_err(|e| format!("AddStream(H264) failed: {}", e))?;

            // --- Video input stream (RGB32 top-down BGRx) ---
            let in_video: IMFMediaType = MFCreateMediaType()
                .map_err(|e| format!("MFCreateMediaType (video in) failed: {}", e))?;
            in_video
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("Set input major video: {}", e))?;
            in_video
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("Set input RGB32: {}", e))?;
            in_video
                .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
                .map_err(|e| format!("Set input interlace: {}", e))?;
            in_video
                .SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)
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
                .map_err(|e| format!("SetInputMediaType(video) failed: {}", e))?;

            // --- Optional Audio stream (AAC <- PCM 48kHz stereo 16-bit) ---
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

            let _ = GUID::zeroed();
            writer
                .BeginWriting()
                .map_err(|e| format!("IMFSinkWriter::BeginWriting failed: {}", e))?;

            Ok(Self {
                writer,
                video_stream_index,
                audio_stream_index,
                width: w,
                height: h,
                fps,
                _mf_guard: mf_guard,
            })
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Writes a top-down BGRA frame (buffer size >= width * height * 4) at `timestamp_hns`.
    pub fn write_video_frame(
        &self,
        bgra: &[u8],
        timestamp_hns: i64,
        duration_hns: i64,
    ) -> Result<(), String> {
        use windows::Win32::Media::MediaFoundation::{
            IMFMediaBuffer, IMFSample, MFCreateMemoryBuffer, MFCreateSample,
        };

        let expected = (self.width * self.height * 4) as usize;
        if bgra.len() < expected {
            return Err(format!(
                "Video frame too small: got {}, expected {}",
                bgra.len(),
                expected
            ));
        }

        unsafe {
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(expected as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer failed: {}", e))?;
            let mut dst_ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut dst_ptr, None, None)
                .map_err(|e| format!("IMFMediaBuffer::Lock failed: {}", e))?;
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), dst_ptr, expected);
            let _ = buffer.Unlock();
            buffer
                .SetCurrentLength(expected as u32)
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
