//! Makes drawings in large dots of the frames of a clip.

use std::path::Path;

use image::imageops::{self, FilterType};
use image::{Rgba, Rgba32FImage};

use crate::Result;
use crate::clips::{Clip, Dancer};
use crate::cut::cut_out;
use crate::video;

/// Up to this height the outline goes around her: drawn on her, it would leave a small face too
/// narrow.
const SMALL: usize = 200;

/// Which dots of a picture are meant.
pub type Mask = Vec<bool>;

/// Whether any dot, or every dot, at most `reach` away to the sides and up and down is set. There
/// is nothing beyond the edges.
fn around(mask: &Mask, w: usize, reach: usize, any: bool) -> Mask {
    let pass = |mask: &Mask, line: usize, step: usize| -> Mask {
        (0..mask.len())
            .map(|at| {
                let place = at / step % line;
                let first = at - place * step;
                let mut near = (place.saturating_sub(reach)..=place + reach)
                    .map(|place| place < line && mask[first + place * step]);
                if any {
                    near.any(|dot| dot)
                } else {
                    place >= reach && near.all(|dot| dot)
                }
            })
            .collect()
    };
    pass(&pass(mask, w, 1), mask.len() / w, w)
}

pub fn dilated(mask: &Mask, w: usize, reach: usize) -> Mask {
    around(mask, w, reach, true)
}

pub fn eroded(mask: &Mask, w: usize, reach: usize) -> Mask {
    around(mask, w, reach, false)
}

/// The dots next to this one, and nothing for those beyond the edges.
fn beside(at: usize, w: usize, len: usize) -> [Option<usize>; 4] {
    [
        (!at.is_multiple_of(w)).then(|| at - 1),
        (at % w + 1 < w).then_some(at + 1),
        at.checked_sub(w),
        Some(at + w).filter(|&at| at < len),
    ]
}

/// Drops what hangs together with fewer than five dots, corners counted.
fn without_crumbs(mask: &mut Mask, w: usize) {
    let mut seen = vec![false; mask.len()];
    for start in 0..mask.len() {
        if !mask[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut lot = vec![start];
        let mut next = 0;
        while let Some(&at) = lot.get(next) {
            next += 1;
            let (x, y) = (at % w, at / w);
            for y in y.saturating_sub(1)..=(y + 1).min(mask.len() / w - 1) {
                for x in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let other = y * w + x;
                    if mask[other] && !seen[other] {
                        seen[other] = true;
                        lot.push(other);
                    }
                }
            }
        }
        if lot.len() < 5 {
            lot.iter().for_each(|&at| mask[at] = false);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Dot {
    Nothing,
    Inside([u8; 3]),
    Line([u8; 3]),
}

/// All the drawings of a clip, one after another.
pub struct Drawings {
    pub w: usize,
    pub h: usize,
    /// Where they are from the place she stands on.
    pub x: i32,
    pub y: i32,
    dots: Vec<Dot>,
}

/// From a frame to dots: how much smaller, and the place she stands on.
struct Place {
    scale: f32,
    middle: f32,
    floor: f32,
}

impl Place {
    /// By the first frame, where she stands in the common pose.
    fn of(pose: &[[f32; 4]], w: usize, height: usize) -> Option<Place> {
        let solid = |row: usize| pose[row * w..][..w].iter().map(|dot| dot[3] > 128.0);
        let rows: Vec<usize> = (0..pose.len() / w)
            .filter(|&row| solid(row).any(|dot| dot))
            .collect();
        let (top, floor) = (*rows.first()?, *rows.last()?);
        let feet: Vec<usize> = (0..w)
            .filter(|&x| (floor - (floor - top) / 12..floor).any(|y| pose[y * w + x][3] > 128.0))
            .collect();
        Some(Place {
            scale: height as f32 / (floor - top) as f32,
            middle: (feet.first()? + feet.last()?) as f32 / 2.0,
            floor: floor as f32,
        })
    }
}

/// The answer is from 0 to 255 too, but the library takes 1 for the most there can be.
fn shrink(frame: &[[f32; 4]], w: usize, size: (usize, usize)) -> Rgba32FImage {
    // Without the colour of what is not seen, or it would come in at the edges.
    let image = Rgba32FImage::from_fn(w as u32, (frame.len() / w) as u32, |x, y| {
        let [red, green, blue, alpha] = frame[y as usize * w + x as usize].map(|part| part / 255.0);
        Rgba([red * alpha, green * alpha, blue * alpha, alpha])
    });
    let mut small = imageops::resize(&image, size.0 as u32, size.1 as u32, FilterType::Lanczos3);
    for Rgba([red, green, blue, alpha]) in small.pixels_mut() {
        for part in [red, green, blue] {
            *part = if *alpha < 0.002 {
                0.0
            } else {
                (*part / *alpha).min(1.0)
            };
        }
    }
    let soft = imageops::blur(&small, 1.0);
    for (dot, soft) in small.pixels_mut().zip(soft.pixels()) {
        for (part, soft) in dot.0.iter_mut().zip(soft.0) {
            *part = (*part + (*part - soft) * 0.9).clamp(0.0, 1.0);
        }
        for part in &mut dot.0[..3] {
            *part = (*part - 0.5) * 1.12 + 0.5;
        }
        dot.0 = dot.0.map(|part| part.clamp(0.0, 1.0) * 255.0);
    }
    small
}

fn outlined(image: &Rgba32FImage, height: usize) -> Vec<Dot> {
    let w = image.width() as usize;
    let mut solid: Mask = image.pixels().map(|dot| dot[3] > 120.0).collect();
    without_crumbs(&mut solid, w);
    let colours: Vec<[u8; 3]> = image
        .pixels()
        .zip(&solid)
        .map(|(dot, &solid)| {
            if solid {
                [0, 1, 2].map(|part| dot[part] as u8)
            } else {
                [0; 3]
            }
        })
        .collect();
    let line = |[red, green, blue]: [u8; 3]| {
        let dark = |part: u8, least: f32| (f32::from(part) * 0.35 + least) as u8;
        Dot::Line([dark(red, 12.0), dark(green, 8.0), dark(blue, 20.0)])
    };
    // A finger or a lock two dots wide would be all outline.
    let wide = dilated(&eroded(&solid, w, 1), w, 1);
    (0..solid.len())
        .map(|at| {
            let near = beside(at, w, solid.len());
            if solid[at] {
                let is_edge = near.iter().any(|near| near.is_none_or(|near| !solid[near]));
                if height >= SMALL && is_edge && wide[at] {
                    line(colours[at])
                } else {
                    Dot::Inside(colours[at])
                }
            } else if height < SMALL && near.iter().flatten().any(|&near| solid[near]) {
                let lightest =
                    |part: usize| near.iter().flatten().map(|&near| colours[near][part]).max();
                line([0, 1, 2].map(|part| lightest(part).unwrap_or(0)))
            } else {
                Dot::Nothing
            }
        })
        .collect()
}

impl Drawings {
    pub fn of(dancer: &Dancer, clip: &Clip, height: usize, per_beat: usize) -> Result<Drawings> {
        let chosen: Vec<usize> = clip
            .beats
            .windows(2)
            .flat_map(|beat| {
                (0..per_beat)
                    .map(|at| beat[0] + ((beat[1] - beat[0]) * at + per_beat / 2) / per_beat)
            })
            .map(|frame| {
                clip.instead
                    .iter()
                    .find(|(bad, _)| *bad == frame)
                    .map_or(frame, |(_, good)| *good)
            })
            .collect();

        let mut place = None;
        let mut size = (0, 0);
        let mut pictures = vec![Vec::new(); chosen.len()];
        let mut before = 0;
        for &(name, first, last) in clip.parts {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("clips")
                .join(dancer.name);
            let mut count = 0;
            video::read(&path.join(format!("{name}.mp4")), |at, frame| {
                if at < first || at >= last {
                    return;
                }
                let at = before + at - first;
                count += 1;
                if at > 0 && !chosen.contains(&at) {
                    return;
                }
                let frame = frame();
                let cut = cut_out(&frame, dancer.ground);
                if at == 0 {
                    place = Place::of(&cut, frame.w, height);
                }
                let Some(Place { scale, .. }) = place else {
                    return;
                };
                size = [frame.w, frame.h]
                    .map(|side| (side as f32 * scale).round() as usize)
                    .into();
                let picture = outlined(&shrink(&cut, frame.w, size), height);
                for (slot, _) in pictures
                    .iter_mut()
                    .zip(&chosen)
                    .filter(|(_, frame)| **frame == at)
                {
                    slot.clone_from(&picture);
                }
            })?;
            before += count;
        }
        let Some(Place {
            scale,
            middle,
            floor,
        }) = place
        else {
            return Err(format!("nobody is seen in {}/{}", dancer.name, clip.name).into());
        };
        if pictures.iter().any(Vec::is_empty) {
            return Err(format!("{}/{} is shorter than its beats", dancer.name, clip.name).into());
        }

        // Only the part where there is something in any of them.
        let is_used = |x: usize, y: usize| {
            pictures
                .iter()
                .any(|picture| picture[y * size.0 + x] != Dot::Nothing)
        };
        let columns: Vec<usize> = (0..size.0)
            .filter(|&x| (0..size.1).any(|y| is_used(x, y)))
            .collect();
        let rows: Vec<usize> = (0..size.1)
            .filter(|&y| (0..size.0).any(|x| is_used(x, y)))
            .collect();
        let (left, right) = (columns[0], columns[columns.len() - 1]);
        let (top, bottom) = (rows[0], rows[rows.len() - 1]);
        let dots = pictures
            .iter()
            .flat_map(|picture| {
                (top..=bottom).flat_map(move |y| &picture[y * size.0 + left..=y * size.0 + right])
            })
            .copied()
            .collect();
        Ok(Drawings {
            w: right - left + 1,
            h: bottom - top + 1,
            x: left as i32 - (middle * scale).round() as i32,
            y: top as i32 - (floor * scale).round() as i32,
            dots,
        })
    }

    /// The colours of all dots of the outline, or of all others.
    pub fn colours(&self, line: bool) -> impl Iterator<Item = [u8; 3]> {
        self.dots.iter().filter_map(move |dot| match dot {
            Dot::Inside(colour) if !line => Some(*colour),
            Dot::Line(colour) if line => Some(*colour),
            _ => None,
        })
    }

    /// Every dot as a number, 0 where there is nothing.
    pub fn numbered(
        &self,
        mut inside: impl FnMut([u8; 3]) -> usize,
        mut line: impl FnMut([u8; 3]) -> usize,
    ) -> Vec<u8> {
        let number = |dot: &Dot| match dot {
            Dot::Nothing => 0,
            Dot::Inside(colour) => inside(*colour) as u8,
            Dot::Line(colour) => line(*colour) as u8,
        };
        self.dots.iter().map(number).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(rows: &[&str]) -> Mask {
        rows.concat().bytes().map(|dot| dot == b'#').collect()
    }

    #[test]
    fn a_mask_grows_and_shrinks_by_whole_dots() {
        let dot = mask(&[".....", ".....", "..#..", ".....", "....."]);
        let square = mask(&[".....", ".###.", ".###.", ".###.", "....."]);
        assert_eq!(dilated(&dot, 5, 1), square);
        assert_eq!(eroded(&square, 5, 1), dot);
        // There is nothing beyond the edges.
        assert_eq!(eroded(&vec![true; 9], 3, 1), mask(&["...", ".#.", "..."]));
    }

    #[test]
    fn crumbs_are_dropped() {
        let mut dots = mask(&["##..#", "....#", "#...#", ".#..#", "#...#"]);
        without_crumbs(&mut dots, 5);
        assert_eq!(dots, mask(&["....#", "....#", "....#", "....#", "....#"]));
    }
}
