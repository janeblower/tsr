//! Few colours in place of many.

use std::collections::HashMap;

/// A dot takes the colour of its neighbour if they differ less than this: nobody sees it, and it
/// packs better.
const ALIKE: i32 = 18;

type Colour = [u8; 3];

fn far(one: Colour, other: Colour) -> i32 {
    (0..3)
        .map(|part| (i32::from(one[part]) - i32::from(other[part])).pow(2))
        .sum()
}

fn nearest(colours: &[Colour], dot: Colour) -> usize {
    (0..colours.len())
        .min_by_key(|&at| far(colours[at], dot))
        .unwrap_or(0)
}

/// The mean of colours that each came so many times.
fn mean<'a>(dots: impl Iterator<Item = &'a (Colour, u64)>) -> Option<Colour> {
    let mut sum = [0; 3];
    let mut all = 0;
    for (dot, times) in dots {
        for part in 0..3 {
            sum[part] += u64::from(dot[part]) * times;
        }
        all += times;
    }
    (all > 0).then(|| sum.map(|part| ((part + all / 2) / all) as u8))
}

pub struct Palette {
    colours: Vec<Colour>,
    known: HashMap<Colour, usize>,
}

impl Palette {
    pub fn new(colours: Vec<Colour>) -> Palette {
        Palette {
            colours,
            known: HashMap::new(),
        }
    }

    pub fn nearest(&mut self, dot: Colour) -> usize {
        *self
            .known
            .entry(dot)
            .or_insert_with(|| nearest(&self.colours, dot))
    }

    /// The `count` colours that stand best for all of these: the largest lot of them is halved
    /// again and again, then each colour moves to the middle of those that are nearest to it.
    pub fn of(dots: impl IntoIterator<Item = Colour>, count: usize) -> Vec<Colour> {
        let mut times = HashMap::new();
        for dot in dots {
            *times.entry(dot).or_insert(0u64) += 1;
        }
        let mut dots: Vec<(Colour, u64)> = times.into_iter().collect();
        // The order of a map is another one every time.
        dots.sort_unstable();
        let mut lots = vec![dots.clone()];
        while lots.len() < count {
            let largest = (0..lots.len())
                .filter(|&at| lots[at].len() > 1)
                .max_by_key(|&at| lots[at].iter().map(|(_, times)| times).sum::<u64>());
            let Some(at) = largest else { break };
            let mut lot = lots.swap_remove(at);
            let width = |part: usize| {
                let parts = || lot.iter().map(move |(dot, _)| dot[part]);
                parts().max().unwrap_or(0) - parts().min().unwrap_or(0)
            };
            let widest = (0..3).max_by_key(|&part| width(part)).unwrap_or(0);
            lot.sort_by_key(|(dot, _)| dot[widest]);
            let half = lot.iter().map(|(_, times)| times).sum::<u64>() / 2;
            let mut passed = 0;
            let middle = lot.iter().position(|(_, times)| {
                passed += times;
                passed > half
            });
            let other = lot.split_off(middle.unwrap_or(0).clamp(1, lot.len() - 1));
            lots.extend([lot, other]);
        }
        let mut colours: Vec<Colour> = lots.iter().filter_map(|lot| mean(lot.iter())).collect();
        for _ in 0..3 {
            let mut lots = vec![Vec::new(); colours.len()];
            for dot in &dots {
                lots[nearest(&colours, dot.0)].push(*dot);
            }
            for (colour, lot) in colours.iter_mut().zip(&lots) {
                *colour = mean(lot.iter()).unwrap_or(*colour);
            }
        }
        colours
    }
}

/// Evens out dots that are nearly of the colour of the one to the left or above. Zero is no dot.
pub fn smooth(dots: &mut [u8], w: usize, h: usize, colours: &[Colour]) {
    let alike = |one: u8, other: u8| {
        one != 0
            && other != 0
            && far(colours[one as usize], colours[other as usize]) <= ALIKE.pow(2)
    };
    for picture in dots.chunks_exact_mut(w * h) {
        for (step, skip) in [(1, 0), (w, w)] {
            for at in skip..w * h {
                let has_before = step == w || at % w > 0;
                if has_before && alike(picture[at], picture[at - step]) {
                    picture[at] = picture[at - step];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_palette_has_the_colours_there_are() {
        let dots = [[0, 0, 0], [0, 0, 0], [200, 0, 0], [0, 0, 250]];
        let mut colours = Palette::of(dots, 8);
        colours.sort_unstable();
        assert_eq!(colours, [[0, 0, 0], [0, 0, 250], [200, 0, 0]]);
        assert_eq!(Palette::new(colours).nearest([190, 9, 9]), 2);
    }

    #[test]
    fn only_dots_that_are_alike_are_evened_out() {
        let colours = [[0; 3], [100; 3], [105; 3], [200; 3]];
        let mut dots = [1, 2, 3, 2, 0, 3];
        smooth(&mut dots, 3, 2, &colours);
        assert_eq!(dots, [1, 1, 3, 1, 0, 3]);
    }
}
