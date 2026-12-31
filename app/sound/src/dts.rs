//! DTS, of which only the core is decoded: what makes it lossless, or adds channels, comes after it
//! in a frame and is left alone. A core of 5.1 has the rear centre of 6.1 in its sides already.

use oxideav_core::{CodecId, CodecParameters, CodecRegistry, Decoder, Frame, Packet, TimeBase};

use super::bounded;

pub fn decoder() -> Option<Box<dyn Decoder>> {
    let mut registry = CodecRegistry::new();
    oxideav_dts::register_codecs(&mut registry);
    let parameters = CodecParameters::audio(CodecId::new("dts"));
    registry.first_decoder(&parameters).ok()
}

/// Of the centre and of the rear in the stereo.
const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
const LEFT: [f32; 2] = [1.0, 0.0];
const RIGHT: [f32; 2] = [0.0, 1.0];
const CENTRE: [f32; 2] = [SIDE, SIDE];
const REAR: [f32; 2] = [SIDE * SIDE, SIDE * SIDE];
const REAR_LEFT: [f32; 2] = [SIDE, 0.0];
const REAR_RIGHT: [f32; 2] = [0.0, SIDE];

/// The length of a core, how its channels go into the stereo, and samples in a second. By its head
/// (ETSI TS 102 114, 5.3.1); the low frequencies come after these channels and stay out.
fn about(frame: &[u8]) -> Option<(usize, &'static [[f32; 2]], u32)> {
    let &[0x7f, 0xfe, 0x80, 0x01, _, a, b, c, d, ..] = frame else {
        return None;
    };
    let length = (usize::from(a & 3) << 12 | usize::from(b) << 4 | usize::from(c >> 4)) + 1;
    let channels: &[[f32; 2]] = match (c & 15) << 2 | d >> 6 {
        0 => &[CENTRE],
        1..=4 => &[LEFT, RIGHT],
        5 => &[CENTRE, LEFT, RIGHT],
        6 => &[LEFT, RIGHT, REAR],
        7 => &[CENTRE, LEFT, RIGHT, REAR],
        8 => &[LEFT, RIGHT, REAR_LEFT, REAR_RIGHT],
        9 => &[CENTRE, LEFT, RIGHT, REAR_LEFT, REAR_RIGHT],
        _ => return None,
    };
    let rate = match d >> 2 & 15 {
        3 => 32_000,
        8 => 44_100,
        13 => 48_000,
        _ => return None,
    };
    Some((length, channels, rate))
}

/// Samples in a second; 0 if it is no frame, or one that is not decoded.
pub fn rate(frame: &[u8]) -> u32 {
    about(frame).map_or(0, |(_, _, rate)| rate)
}

/// Decodes one frame; the sound is left and right in turn. What is broken is silent.
pub fn sound(decoder: &mut dyn Decoder, frame: &[u8], out: &mut Vec<f32>) {
    let Some((length, channels, _)) = about(frame) else {
        return;
    };
    let core = frame.get(..length).unwrap_or(frame);
    let packet = Packet::new(0, TimeBase::new(1, 48_000), core.to_vec());
    if decoder.send_packet(&packet).is_err() {
        return;
    }
    let Ok(Frame::Audio(frame)) = decoder.receive_frame() else {
        return;
    };
    // As loud as AC-3 of the same channels, and no louder than it is.
    let all: f32 = channels.iter().map(|channel| channel[0]).sum();
    let gain = (2.0 / all).min(1.0);
    let planes: Vec<&[[u8; 4]]> = frame.data.iter().map(|plane| plane.as_chunks().0).collect();
    for at in 0..frame.samples as usize {
        for side in [0, 1] {
            let mixed = channels.iter().zip(&planes).map(|(channel, plane)| {
                let sample = plane.get(at).map_or(0, |bytes| i32::from_le_bytes(*bytes));
                channel[side] * sample as f32 / 2_f32.powi(31)
            });
            out.push(bounded(mixed.sum::<f32>() * gain));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{about_equal, film, loudness, torture};

    fn made(channels: u16, one: u16) -> Vec<u8> {
        let mut registry = CodecRegistry::new();
        oxideav_dts::register_codecs(&mut registry);
        film(&registry, "dts", channels, one)
    }

    #[test]
    fn frames_become_stereo() {
        let front = 2.0 / (1.0 + 2.0 * SIDE);
        // The encoder takes left, right, centre, low frequencies and the sides.
        for (channels, one, wanted) in [
            (2, 0, [1.0, 1.0]),
            (6, 0, [front, 0.0]),
            (6, 1, [0.0, front]),
            (6, 2, [front * SIDE, front * SIDE]),
            (6, 3, [0.0, 0.0]),
            (6, 4, [front * SIDE, 0.0]),
        ] {
            let film = made(channels, one);
            let mut decoder = decoder().unwrap();
            let (mut rest, mut out) = (&film[..], Vec::new());
            while let Some((length, _, rate)) = about(rest) {
                assert_eq!(rate, 48_000);
                // After a core may come what is not for us.
                let mut frame = rest[..length].to_vec();
                frame.extend([0x64, 0x58, 0x20, 0x25, 1, 2, 3]);
                sound(decoder.as_mut(), &frame, &mut out);
                rest = &rest[length..];
            }
            assert!(out.len() >= 2 * 1536 * 19, "{channels}: {}", out.len());
            about_equal(loudness(&out), wanted);
        }
    }

    #[test]
    fn broken_frames_do_no_harm() {
        torture(&made(6, 0));
    }
}
