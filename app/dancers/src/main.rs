//! Draws the dancers in large dots, out of their clips.
//!
//! usage: tsr-dancers TO [HEIGHT [PER_BEAT]]
//!
//! Writes into TO the dots of every clip, each the number of a colour, and dancers.json, which tells
//! what is what. Then app/ui/src/features/dancers/pack.ts packs them.

mod clips;
mod colours;
mod cut;
mod drawing;
mod video;

use std::error::Error;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::{env, fs, thread};

use clips::{DANCERS, Dancer};
use colours::{Palette, smooth};
use drawing::Drawings;

/// Colours of a dancer and of her outline. The packer has room for 63.
const COLOURS: usize = 48;
const OUTLINE: usize = 12;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// A clip as the packer and the page want it.
struct Clip {
    name: &'static str,
    beats: usize,
    count: usize,
    w: usize,
    h: usize,
    x: i32,
    y: i32,
}

struct Drawn {
    who: &'static str,
    colours: Vec<[u8; 3]>,
    clips: Vec<Clip>,
}

fn draw(dancer: &Dancer, height: usize, per_beat: usize, to: &Path) -> Result<Drawn> {
    let mut drawn = Vec::new();
    for clip in dancer.clips {
        drawn.push((clip, Drawings::of(dancer, clip, height, per_beat)?));
    }
    // One palette for all clips, or the colours would jump between them.
    let all = |line: bool| drawn.iter().flat_map(move |(_, one)| one.colours(line));
    let eyes: Vec<[u8; 3]> = all(false).filter(|dot| (dancer.eyes)(*dot)).collect();
    let eyes = if eyes.is_empty() {
        Vec::new()
    } else {
        Palette::of(eyes, 1)
    };
    let mut inner = Palette::of(all(false), COLOURS - eyes.len());
    inner.extend(eyes);
    let outer = Palette::of(all(true), OUTLINE);
    let first_outer = inner.len() + 1;
    let (mut inside, mut outside) = (Palette::new(inner.clone()), Palette::new(outer.clone()));
    let colours: Vec<[u8; 3]> = [vec![[0; 3]], inner, outer].concat();

    let mut clips = Vec::new();
    for (clip, one) in &drawn {
        let mut dots = one.numbered(
            |dot| 1 + inside.nearest(dot),
            |dot| first_outer + outside.nearest(dot),
        );
        smooth(&mut dots, one.w, one.h, &colours);
        fs::write(
            to.join(format!("{}-{}.dots", dancer.name, clip.name)),
            &dots,
        )?;
        clips.push(Clip {
            name: clip.name,
            beats: clip.beats.len() - 1,
            count: dots.len() / (one.w * one.h),
            w: one.w,
            h: one.h,
            x: one.x,
            y: one.y,
        });
    }
    Ok(Drawn {
        who: dancer.name,
        colours,
        clips,
    })
}

/// The names in it are ours, so there is nothing to escape.
fn json(all: &[Drawn], per_beat: usize) -> String {
    // One box for all: with her own, the next dancer would be of another height.
    let clips = || all.iter().flat_map(|one| &one.clips);
    let x = clips().map(|clip| clip.x).min().unwrap_or(0);
    let y = clips().map(|clip| clip.y).min().unwrap_or(0);
    let w = clips()
        .map(|clip| clip.x + clip.w as i32)
        .max()
        .unwrap_or(0)
        - x;
    let h = clips()
        .map(|clip| clip.y + clip.h as i32)
        .max()
        .unwrap_or(0)
        - y;
    let dancers = all.iter().map(|one| {
        let colours = one.colours.iter().flatten().fold(String::new(), |mut text, part| {
            let _ = write!(text, "{part:02x}");
            text
        });
        let clips: Vec<String> = one.clips.iter().map(|clip| {
            let Clip { name, beats, count, w, h, x, y } = clip;
            format!(r#"{{"name":"{name}","beats":{beats},"count":{count},"w":{w},"h":{h},"x":{x},"y":{y}}}"#)
        }).collect();
        format!(
            r#""{}":{{"box":{{"x":{x},"y":{y},"w":{w},"h":{h}}},"perBeat":{per_beat},"colours":"{colours}","clips":[{}]}}"#,
            one.who,
            clips.join(",")
        )
    });
    format!("{{{}}}", dancers.collect::<Vec<_>>().join(","))
}

fn number(text: Option<String>, usual: usize, least: usize, most: usize) -> Result<usize> {
    let Some(text) = text else { return Ok(usual) };
    match text.parse() {
        Ok(number) if (least..=most).contains(&number) => Ok(number),
        _ => Err(format!("{text:?} is not a number from {least} to {most}").into()),
    }
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let to = PathBuf::from(
        args.next()
            .ok_or("usage: tsr-dancers TO [HEIGHT [PER_BEAT]]")?,
    );
    let height = number(args.next(), 140, 60, 400)?;
    let per_beat = number(args.next(), 6, 2, 12)?;
    fs::create_dir_all(&to)?;
    let all: Result<Vec<Drawn>> = thread::scope(|scope| {
        let to = &to;
        let work: Vec<_> = DANCERS
            .iter()
            .map(|dancer| scope.spawn(move || draw(dancer, height, per_beat, to)))
            .collect();
        work.into_iter()
            .map(|one| {
                one.join()
                    .unwrap_or_else(|_| Err("a dancer was not drawn".into()))
            })
            .collect()
    });
    fs::write(to.join("dancers.json"), json(&all?, per_beat))?;
    Ok(())
}
