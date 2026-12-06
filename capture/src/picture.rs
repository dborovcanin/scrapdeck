use anyhow::{Result, ensure};
use png::{BitDepth, Decoder, Encoder, Limits, Transformations};
use std::io::Cursor;

const THUMBNAIL_EDGE: u32 = 192;
const MAX_PIXELS: u32 = 16 * 1024 * 1024;

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub thumbnail: Vec<u8>,
}

pub fn preview(png: &[u8]) -> Result<Picture> {
    let mut decoder = Decoder::new_with_limits(
        Cursor::new(png),
        Limits {
            bytes: 8 * 1024 * 1024,
        },
    );
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let info = decoder.read_header_info()?;
    let (width, height) = (info.width, info.height);
    ensure!(
        width > 0
            && height > 0
            && width <= 16_384
            && height <= 16_384
            && width
                .checked_mul(height)
                .is_some_and(|pixels| pixels <= MAX_PIXELS),
        "Clipboard image dimensions exceed limits"
    );
    let interlaced = info.interlaced;
    let mut reader = decoder.read_info()?;
    let (color, depth) = reader.output_color_type();
    ensure!(
        depth == BitDepth::Eight,
        "Unsupported clipboard image format"
    );
    let channels = color.samples();
    let divisor = width.max(height).max(THUMBNAIL_EDGE);
    let thumb_width = (width * THUMBNAIL_EDGE / divisor).max(1);
    let thumb_height = (height * THUMBNAIL_EDGE / divisor).max(1);
    let mut pixels = Vec::with_capacity((thumb_width * thumb_height) as usize * channels);
    let sample_row = |row: &[u8], pixels: &mut Vec<u8>| {
        for x in 0..thumb_width {
            let offset = (x * width / thumb_width) as usize * channels;
            pixels.extend_from_slice(&row[offset..offset + channels]);
        }
    };
    if interlaced {
        // Adam7 samples are split across passes. Only this less common format needs a full frame.
        let mut frame = vec![
            0;
            reader
                .output_buffer_size()
                .ok_or_else(|| anyhow::anyhow!("Invalid PNG buffer size"))?
        ];
        let output = reader.next_frame(&mut frame)?;
        for y in 0..thumb_height {
            let offset = (y * height / thumb_height) as usize * output.line_size;
            sample_row(&frame[offset..offset + output.line_size], &mut pixels);
        }
    } else {
        let mut output_y = 0;
        let mut y = 0;
        while let Some(row) = reader.next_row()? {
            if output_y < thumb_height && y == output_y * height / thumb_height {
                sample_row(row.data(), &mut pixels);
                output_y += 1;
            }
            y += 1;
        }
    }
    reader.finish()?;

    let mut thumbnail = Vec::new();
    let mut encoder = Encoder::new(&mut thumbnail, thumb_width, thumb_height);
    encoder.set_color(color);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(Picture {
        width,
        height,
        thumbnail,
    })
}
