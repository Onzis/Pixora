use gif::{Encoder, Frame, Repeat};
use image::{RgbaImage, imageops::FilterType};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

const MAX_GIF_DIMENSION: u32 = 1280;

pub struct GifStreamEncoder {
    encoder: Encoder<BufWriter<File>>,
    src_width: u32,
    src_height: u32,
    out_width: u32,
    out_height: u32,
    speed: i32,
}

/// Computes proportional output dimensions capped to `max_dim` on the longest side.
pub fn compute_gif_dimensions(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let w = width.max(2);
    let h = height.max(2);
    let max_side = w.max(h);
    if max_side <= max_dim || max_dim < 2 {
        return (w, h);
    }
    let scale = max_dim as f32 / max_side as f32;
    let out_w = ((w as f32 * scale).round() as u32).max(2);
    let out_h = ((h as f32 * scale).round() as u32).max(2);
    (out_w, out_h)
}

impl GifStreamEncoder {
    pub fn new(path: &Path, width: u32, height: u32, speed: i32) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let (out_w, out_h) = compute_gif_dimensions(width, height, MAX_GIF_DIMENSION);
        let file = File::create(path).map_err(|e| format!("Failed to create GIF file: {}", e))?;
        let writer = BufWriter::new(file);

        let mut encoder = Encoder::new(writer, out_w as u16, out_h as u16, &[])
            .map_err(|e| format!("Failed to initialize GIF encoder: {}", e))?;
        encoder
            .set_repeat(Repeat::Infinite)
            .map_err(|e| format!("Failed to configure GIF repeat: {}", e))?;

        Ok(Self {
            encoder,
            src_width: width,
            src_height: height,
            out_width: out_w,
            out_height: out_h,
            speed: speed.clamp(1, 30),
        })
    }

    pub fn out_dimensions(&self) -> (u32, u32) {
        (self.out_width, self.out_height)
    }

    /// Writes a top-down BGRA frame with duration in centiseconds (10ms units).
    pub fn write_bgra_frame(&mut self, bgra: &[u8], delay_cs: u16) -> Result<(), String> {
        let expected_len = (self.src_width * self.src_height * 4) as usize;
        if bgra.len() < expected_len {
            return Err(format!(
                "GIF frame buffer too small: got {}, expected {}",
                bgra.len(),
                expected_len
            ));
        }

        let mut rgba = vec![0u8; expected_len];
        for (src, dst) in bgra[..expected_len]
            .chunks_exact(4)
            .zip(rgba.chunks_exact_mut(4))
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }

        let mut final_pixels = if self.out_width != self.src_width || self.out_height != self.src_height {
            let img = RgbaImage::from_raw(self.src_width, self.src_height, rgba)
                .ok_or_else(|| "Failed to build RgbaImage for GIF scaling".to_string())?;
            image::imageops::resize(&img, self.out_width, self.out_height, FilterType::Triangle)
                .into_raw()
        } else {
            rgba
        };

        let mut frame = Frame::from_rgba_speed(
            self.out_width as u16,
            self.out_height as u16,
            &mut final_pixels,
            self.speed,
        );
        frame.delay = delay_cs.max(2);

        self.encoder
            .write_frame(&frame)
            .map_err(|e| format!("Failed to write GIF frame: {}", e))?;

        Ok(())
    }

    pub fn finish(self) -> Result<(), String> {
        let mut writer = self
            .encoder
            .into_inner()
            .map_err(|e| format!("Failed to finalize GIF writer: {}", e))?;
        writer
            .flush()
            .map_err(|e| format!("Failed to flush GIF output: {}", e))
    }
}
