//! AC-3 and E-AC-3 to stereo, for a page: it writes compressed frames to `input`, calls `decode`
//! and finds the sound at `output`.

use std::cell::RefCell;

use oxideav_ac3::decoder::make_eac3_decoder;
use oxideav_core::{CodecId, CodecParameters, Decoder, Frame, Packet, SampleFormat, TimeBase};

/// The most that is given at once.
const INPUT: usize = 256 << 10;

struct State {
    input: Vec<u8>,
    output: Vec<f32>,
    decoder: Option<Box<dyn Decoder>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State {
        input: vec![0; INPUT],
        output: Vec::new(),
        decoder: decoder(),
    });
}

fn decoder() -> Option<Box<dyn Decoder>> {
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

/// Decodes frames that follow one another; the sound is left and right in turn. What is broken is
/// silent.
fn sound(decoder: &mut dyn Decoder, frames: &[u8], out: &mut Vec<f32>) {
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
                // Broken frames can be a thousand times too loud.
                out.extend(samples.map(|&one| (f32::from_le_bytes(one) * gain).clamp(-1.0, 1.0)));
            }
            Err(oxideav_core::Error::NeedMore | oxideav_core::Error::Eof) => return,
            Ok(_) | Err(_) => {}
        }
    }
}

#[allow(
    unsafe_code,
    reason = "a name for the page is no danger in a module of its own"
)]
mod exports {
    use super::{INPUT, STATE, about, sound};

    /// Where to put compressed frames: `capacity` bytes at most.
    #[unsafe(no_mangle)]
    pub extern "C" fn input() -> *mut u8 {
        STATE.with_borrow_mut(|state| state.input.as_mut_ptr())
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn capacity() -> usize {
        INPUT
    }

    /// Decodes `length` bytes. Gives how many numbers there are at `output`.
    #[unsafe(no_mangle)]
    pub extern "C" fn decode(length: usize) -> usize {
        STATE.with_borrow_mut(|state| {
            state.output.clear();
            if let Some(decoder) = &mut state.decoder {
                let frames = &state.input[..length.min(INPUT)];
                sound(decoder.as_mut(), frames, &mut state.output);
            }
            state.output.len()
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn output() -> *const f32 {
        STATE.with_borrow(|state| state.output.as_ptr())
    }

    /// Samples in a second of the frame at `input`; 0 if it is none.
    #[unsafe(no_mangle)]
    pub extern "C" fn rate() -> u32 {
        STATE.with_borrow(|state| about(&state.input).map_or(0, |(_, rate)| rate))
    }

    /// Forgets what was before, as after a seek.
    #[unsafe(no_mangle)]
    pub extern "C" fn reset() {
        STATE.with_borrow_mut(|state| {
            if let Some(decoder) = &mut state.decoder {
                let _ = decoder.reset();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideav_core::AudioFrame;

    /// A tone in both channels of the stereo, or in front left of 5.1.
    fn film(codec: &str, channels: u16) -> Vec<u8> {
        let mut parameters = CodecParameters::audio(CodecId::new(codec));
        parameters.sample_rate = Some(48_000);
        parameters.channels = Some(channels);
        parameters.sample_format = Some(SampleFormat::S16);
        parameters.bit_rate = Some(384_000);
        let mut registry = oxideav_core::CodecRegistry::new();
        oxideav_ac3::register_codecs(&mut registry);
        let mut encoder = registry.first_encoder(&parameters).unwrap();
        let samples = 1536 * 20;
        let wave = (0..samples).flat_map(|at| {
            let value = (f64::from(at) * 440.0 * std::f64::consts::TAU / 48_000.0).sin();
            let value = (value * 8192.0) as i16;
            (0..channels).map(move |channel| {
                if channel < 1 || channels == 2 {
                    value
                } else {
                    0
                }
            })
        });
        let data = vec![wave.flat_map(i16::to_le_bytes).collect()];
        let frame = AudioFrame {
            samples,
            pts: None,
            data,
        };
        encoder.send_frame(&Frame::Audio(frame)).unwrap();
        encoder.flush().unwrap();
        let mut out = Vec::new();
        while let Ok(packet) = encoder.receive_packet() {
            out.extend(packet.data);
        }
        out
    }

    fn loudness(samples: impl Iterator<Item = f32>) -> f32 {
        let (count, sum) = samples.fold((0, 0.0), |(count, sum), one| (count + 1, sum + one * one));
        (sum / count as f32).sqrt()
    }

    #[test]
    fn frames_become_stereo() {
        // The tone is a quarter of the loudest, and its mean that by the root of two. How much of
        // the centre and of the rear goes into the stereo, the encoders write differently.
        let tone = 0.25 / 2_f32.sqrt();
        for (codec, channels, wanted) in [
            ("ac3", 2, [tone, tone]),
            ("eac3", 2, [tone, tone]),
            ("ac3", 6, [tone * LOUDER / 2.094, 0.0]),
            ("eac3", 6, [tone * LOUDER / 2.414, 0.0]),
        ] {
            let film = film(codec, channels);
            assert_eq!(
                about(&film),
                Some((if channels == 2 { 2 } else { 7 }, 48_000))
            );
            let mut decoder = decoder().unwrap();
            let mut out = Vec::new();
            sound(decoder.as_mut(), &film, &mut out);
            assert_eq!(out.len(), 2 * 1536 * 20, "{codec} {channels}");
            let steady = &out[2 * 3000..];
            for (side, wanted) in wanted.into_iter().enumerate() {
                let heard = loudness(steady.iter().skip(side).step_by(2).copied());
                assert!(
                    (heard - wanted).abs() < 0.01,
                    "{codec} {channels}: {heard}, not {wanted}"
                );
            }
        }
    }

    #[test]
    fn broken_frames_do_no_harm() {
        let mut decoder = decoder().unwrap();
        for codec in ["ac3", "eac3"] {
            let film = film(codec, 6);
            let mut noise = 1_u32;
            let mut out = Vec::new();
            for turn in 0..2000 {
                let mut broken = film[..film.len() / 4].to_vec();
                for _ in 0..=turn % 40 {
                    noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let at = (noise >> 8) as usize % broken.len();
                    broken[at] = (noise >> 3) as u8;
                }
                out.clear();
                sound(decoder.as_mut(), &broken, &mut out);
                assert!(out.iter().all(|one| one.abs() <= 1.0));
            }
        }
    }
}
