//! AC-3 and E-AC-3.

use oxideav_ac3::decoder::make_eac3_decoder;
use oxideav_core::{
    CodecId, CodecParameters, Decoder, Error, Frame, Packet, SampleFormat, TimeBase,
};

use super::bounded;

pub fn decoder() -> Option<Box<dyn Decoder>> {
    // It takes AC-3 as well: each frame tells what it is.
    let mut parameters = CodecParameters::audio(CodecId::new("eac3"));
    parameters.channels = Some(2);
    parameters.sample_format = Some(SampleFormat::F32);
    make_eac3_decoder(&parameters).ok()
}

/// The matrix of the decoder makes several channels quiet enough never to clip, by 8 dB for 5.1.
/// Browsers that play these themselves are not so careful, and films come close to neither.
const LOUDER: f32 = 2.0;

/// How the channels are laid out, and samples in a second. By the head of a frame.
fn about(frame: &[u8]) -> Option<(u8, u32)> {
    let &[0x0b, 0x77, _, _, rate, version, layout, ..] = frame else {
        return None;
    };
    let rates = [48_000, 44_100, 32_000];
    Some(if version >> 3 <= 10 {
        (layout >> 5, *rates.get(usize::from(rate >> 6))?)
    } else {
        let rate = match rates.get(usize::from(rate >> 6)) {
            Some(rate) => *rate,
            None => rates.get(usize::from(rate >> 4 & 3))? / 2,
        };
        (frame[4] >> 1 & 7, rate)
    })
}

/// Samples in a second; 0 if it is no frame.
pub fn rate(frame: &[u8]) -> u32 {
    about(frame).map_or(0, |(_, rate)| rate)
}

/// Decodes frames that follow one another; the sound is left and right in turn. What is broken is
/// silent.
pub fn sound(decoder: &mut dyn Decoder, frames: &[u8], out: &mut Vec<f32>) {
    let packet = Packet::new(0, TimeBase::new(1, 48_000), frames.to_vec());
    if decoder.send_packet(&packet).is_err() {
        return;
    }
    let gain = match about(frames) {
        Some((3.., _)) => LOUDER,
        _ => 1.0,
    };
    // No frame is shorter than that, and one may have been left from before.
    for _ in 0..=frames.len() / 64 + 1 {
        match decoder.receive_frame() {
            Ok(Frame::Audio(frame)) => {
                let samples = frame.data.iter().flat_map(|plane| plane.as_chunks().0);
                out.extend(samples.map(|&one| bounded(f32::from_le_bytes(one) * gain)));
            }
            Err(Error::NeedMore | Error::Eof) => return,
            Ok(_) | Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{about_equal, film, loudness, torture};
    use oxideav_core::CodecRegistry;

    fn made(codec: &str, channels: u16) -> Vec<u8> {
        let mut registry = CodecRegistry::new();
        oxideav_ac3::register_codecs(&mut registry);
        film(&registry, codec, channels, 0)
    }

    #[test]
    fn frames_become_stereo() {
        // How much of the centre and of the rear goes into the stereo, the encoders write.
        for (codec, channels, wanted) in [
            ("ac3", 2, [1.0, 1.0]),
            ("eac3", 2, [1.0, 1.0]),
            ("ac3", 6, [LOUDER / 2.094, 0.0]),
            ("eac3", 6, [LOUDER / 2.414, 0.0]),
        ] {
            let film = made(codec, channels);
            let layout = if channels == 2 { 2 } else { 7 };
            assert_eq!(about(&film), Some((layout, 48_000)));
            let mut out = Vec::new();
            sound(decoder().unwrap().as_mut(), &film, &mut out);
            assert_eq!(out.len(), 2 * 1536 * 20, "{codec} {channels}");
            about_equal(loudness(&out), wanted);
        }
    }

    #[test]
    fn broken_frames_do_no_harm() {
        for codec in ["ac3", "eac3"] {
            torture(&made(codec, 6));
        }
    }
}
