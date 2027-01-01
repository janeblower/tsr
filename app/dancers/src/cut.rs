//! Takes the plain ground away from behind a dancer.

use crate::clips::Ground;
use crate::drawing::{Mask, dilated, eroded};
use crate::video::Frame;

/// The dots of a frame with an alpha channel, all from 0 to 255.
pub fn cut_out(frame: &Frame, ground: Ground) -> Vec<[f32; 4]> {
    let dots: Vec<[f32; 3]> = frame
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|dot| dot.map(f32::from))
        .collect();
    // The ground is more of its colour than anything on her.
    let own = if ground == Ground::Blue { 2 } else { 1 };
    let rest = |dot: &[f32; 3]| dot[0].max(dot[3 - own]);
    let mut full: Vec<f32> = dots[..20 * frame.w]
        .iter()
        .map(|dot| dot[own] - rest(dot))
        .collect();
    let middle = full.len() / 2;
    let full = *full.select_nth_unstable_by(middle, f32::total_cmp).1;
    let (least, most) = if ground == Ground::GreenBehindPale {
        (0.02, 0.32)
    } else {
        (0.12, 0.82)
    };
    let alpha = |dot: &[f32; 3]| {
        let share = (dot[own] - rest(dot) - least * full) / ((most - least) * full);
        255.0 * (1.0 - share.clamp(0.0, 1.0))
    };
    let gaps = match ground {
        Ground::GreenBehindPale => gaps(&dots, frame.w),
        _ => Mask::new(),
    };
    let cut = |(at, dot): (usize, &[f32; 3])| {
        let [red, green, blue] = *dot;
        match ground {
            Ground::Green => [red, green.min(rest(dot)), blue, alpha(dot)],
            Ground::GreenBehindPale => {
                let gap = gaps[at] && green - grey(dot) > -3.0;
                [
                    red,
                    green.min(grey(dot) + 2.0),
                    blue,
                    if gap { 0.0 } else { alpha(dot) },
                ]
            }
            Ground::Blue => {
                // Nothing on her is blue: a smeared glove lets the ground through.
                let blue = blue.min(rest(dot)).min(red + 6.0);
                // Cream glints on the skin would become white dots.
                let cream = red - blue > 28.0 && green - blue > 8.0 && red - green > 12.0;
                let glint = if cream {
                    ((blue - 165.0) / 25.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let [red, green, blue] = [(red, 0.02), (green, 0.16), (blue, 0.3)]
                    .map(|(part, less)| part * (1.0 - glint * less));
                [red, green, blue, alpha(dot)]
            }
        }
    };
    dots.iter().enumerate().map(cut).collect()
}

fn grey(dot: &[f32; 3]) -> f32 {
    (dot[0] + dot[2]) / 2.0
}

/// Between pale locks the ground may be nearly white with a breath of green, but the hair is never
/// greener than grey. A gap is at least three dots wide, a green rim of a lock is not, and a glint
/// on the skin is redder than green.
fn gaps(dots: &[[f32; 3]], w: usize) -> Mask {
    let pale = |dot: &[f32; 3]| dot[1] - grey(dot) > 2.0 && dot[0] > 110.0 && dot[1] > dot[0];
    let pale: Mask = dots.iter().map(pale).collect();
    dilated(&dilated(&eroded(&pale, w, 1), w, 1), w, 3)
}
