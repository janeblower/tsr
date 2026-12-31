//! Sound that browsers do not know to stereo, for a page: it writes compressed frames to `input`,
//! calls `decode` and finds the sound at `output`. Each codec is a module of its own: `ac3`, which
//! is E-AC-3 as well, or `dts`, the core of DTS.

#[cfg(feature = "ac3")]
mod ac3;
#[cfg(feature = "dts")]
mod dts;

use std::cell::RefCell;

#[cfg(feature = "ac3")]
use ac3 as codec;
#[cfg(feature = "dts")]
use dts as codec;
use oxideav_core::Decoder;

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
        decoder: codec::decoder(),
    });
}

/// Broken frames can be a thousand times too loud.
fn bounded(sample: f32) -> f32 {
    sample.clamp(-1.0, 1.0)
}

#[allow(
    unsafe_code,
    reason = "a name for the page is no danger in a module of its own"
)]
mod exports {
    use super::{INPUT, STATE, codec};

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
                codec::sound(decoder.as_mut(), frames, &mut state.output);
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
        STATE.with_borrow(|state| codec::rate(&state.input))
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
    use oxideav_core::{AudioFrame, CodecId, CodecParameters, CodecRegistry, Frame, SampleFormat};

    /// A tone, a quarter as loud as can be, in both channels of the stereo, or in one of 5.1.
    pub fn film(registry: &CodecRegistry, codec: &str, channels: u16, one: u16) -> Vec<u8> {
        let mut parameters = CodecParameters::audio(CodecId::new(codec));
        parameters.sample_rate = Some(48_000);
        parameters.channels = Some(channels);
        parameters.sample_format = Some(SampleFormat::S16);
        parameters.bit_rate = Some(384_000);
        let mut encoder = registry.first_encoder(&parameters).unwrap();
        let samples = 1536 * 20;
        let wave = (0..samples).flat_map(|at| {
            let value = (f64::from(at) * 440.0 * std::f64::consts::TAU / 48_000.0).sin();
            let value = (value * 8192.0) as i16;
            (0..channels).map(move |channel| match channels == 2 || channel == one {
                true => value,
                false => 0,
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

    /// How loud the left and the right are beside the tone.
    pub fn loudness(out: &[f32]) -> [f32; 2] {
        [0, 1].map(|side| {
            let steady = out[2 * 3000..].iter().skip(side).step_by(2);
            let (count, sum) = steady.fold((0, 0.0), |(n, sum), one| (n + 1, sum + one * one));
            (sum / count as f32).sqrt() * 2_f32.sqrt() / 0.25
        })
    }

    pub fn about_equal(heard: [f32; 2], wanted: [f32; 2]) {
        let near = |side: usize| (heard[side] - wanted[side]).abs() < 0.04;
        assert!(near(0) && near(1), "{heard:?}, not {wanted:?}");
    }

    /// Decodes a film with bytes of it changed.
    pub fn torture(film: &[u8]) {
        let mut decoder = codec::decoder().unwrap();
        let (mut noise, mut out) = (1_u32, Vec::new());
        for turn in 0..2000 {
            let mut broken = film[..film.len() / 4].to_vec();
            for _ in 0..=turn % 40 {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (noise >> 8) as usize % broken.len();
                broken[at] = (noise >> 3) as u8;
            }
            out.clear();
            codec::sound(decoder.as_mut(), &broken, &mut out);
            assert!(out.iter().all(|one| one.abs() <= 1.0));
        }
    }
}
