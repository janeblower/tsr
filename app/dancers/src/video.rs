//! Reads the frames of an MP4 file with H.264 in it.

use std::path::Path;

use openh264::decoder::{DecodeOptions, DecodedYUV, Decoder, Flush};
use openh264::formats::YUVSource;
use re_mp4::Mp4;

use crate::Result;

/// A picture with three bytes for a dot.
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<u8>,
}

/// What a decoder wants before each unit. In a file there is its length instead.
const START: [u8; 4] = [0, 0, 0, 1];

/// The sets of parameters out of an `avcC` box: after five bytes, two lists of them.
fn parameters(config: &[u8]) -> Option<Vec<u8>> {
    let mut found = Vec::new();
    let mut rest = config.get(5..)?;
    for mask in [0x1f, 0xff] {
        let (&count, after) = rest.split_first()?;
        rest = after;
        for _ in 0..count & mask {
            let (length, after) = rest.split_first_chunk::<2>()?;
            let (set, after) = after.split_at_checked(u16::from_be_bytes(*length).into())?;
            found.extend_from_slice(&START);
            found.extend_from_slice(set);
            rest = after;
        }
    }
    Some(found)
}

/// Calls `each` with the number of every frame in turn, and with what makes the frame.
pub fn read(path: &Path, mut each: impl FnMut(usize, &dyn Fn() -> Frame)) -> Result<()> {
    let wrong = || format!("{} is not a video with H.264", path.display());
    let (mp4, bytes) = Mp4::read_file(path)?;
    let track = mp4
        .tracks()
        .values()
        .find(|track| track.width > 0)
        .ok_or_else(wrong)?;
    let config = track.raw_codec_config(&mp4).ok_or_else(wrong)?;
    let mut units = parameters(&config).ok_or_else(wrong)?;

    let mut count = 0;
    let mut give = |picture: &DecodedYUV| {
        let (w, h) = picture.dimensions();
        each(count, &|| {
            let mut rgb = vec![0; w * h * 3];
            picture.write_rgb8(&mut rgb);
            Frame { w, h, rgb }
        });
        count += 1;
    };
    let mut decoder = Decoder::new()?;
    for sample in &track.samples {
        let mut rest = bytes.get(sample.byte_range()).ok_or_else(wrong)?;
        while let Some((length, after)) = rest.split_first_chunk::<4>() {
            let length = u32::from_be_bytes(*length) as usize;
            let (unit, after) = after.split_at_checked(length).ok_or_else(wrong)?;
            units.extend_from_slice(&START);
            units.extend_from_slice(unit);
            rest = after;
        }
        // Frames refer to later ones, so none may be forced out early.
        let options = DecodeOptions::new().flush_after_decode(Flush::NoFlush);
        if let Some(picture) = decoder.decode_with_options(&units, options)? {
            give(&picture);
        }
        units.clear();
    }
    for picture in decoder.flush_remaining()? {
        give(&picture);
    }
    Ok(())
}
