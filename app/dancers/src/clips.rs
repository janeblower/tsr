//! What there is to draw.

/// A dance: a part of a video, or of two that meet where she holds the pose.
pub struct Clip {
    pub name: &'static str,
    /// Names of files, and the frames to take of each.
    pub parts: &'static [(&'static str, usize, usize)],
    /// Where the beats fall, by frames. Each clip begins and ends in the common pose, so any may
    /// follow any.
    pub beats: &'static [usize],
    /// Frames with a hand smeared over the face, and the clean ones beside them.
    pub instead: &'static [(usize, usize)],
}

#[derive(Clone, Copy, PartialEq)]
pub enum Ground {
    Green,
    /// For one with something lime on her.
    Blue,
    /// Green behind pale hair, which takes up its light.
    GreenBehindPale,
}

pub struct Dancer {
    pub name: &'static str,
    pub ground: Ground,
    /// Whether a colour is that of her eyes. They are a few dots, so it gets its place by force.
    pub eyes: fn([u8; 3]) -> bool,
    /// What comes first is unpacked first.
    pub clips: &'static [Clip],
}

const ALL: usize = usize::MAX;

macro_rules! clip {
    ($name:literal, $beats:expr) => {
        Clip {
            name: $name,
            parts: &[($name, 0, ALL)],
            beats: &$beats,
            instead: &[],
        }
    };
}

pub const DANCERS: [Dancer; 3] = [
    Dancer {
        name: "cyber",
        ground: Ground::Green,
        eyes: |[red, _, blue]| blue > 150 && red < 110 && blue - red > 90,
        clips: &[
            clip!("calm", [0, 31, 62, 92, 123]),
            clip!("dance", [40, 59, 78, 95, 112]),
            clip!("hands", [0, 16, 26, 36, 46, 57, 67, 77, 87, 98, 107, 123]),
            clip!("steps", [0, 14, 28, 43, 62, 82, 102, 123]),
        ],
    },
    Dancer {
        name: "goth",
        ground: Ground::GreenBehindPale,
        eyes: |_| false,
        clips: &[
            clip!("calm", [2, 25, 48, 72, 95]),
            clip!("dance", [4, 19, 34, 49, 64, 80, 95]),
            clip!("vogue", [0, 14, 28, 42, 56, 70, 84, 98]),
            clip!(
                "hands",
                [0, 8, 18, 28, 38, 48, 58, 69, 79, 89, 100, 110, 120]
            ),
            clip!("lean", [5, 18, 30, 43, 53, 64, 74, 84, 94, 107]),
        ],
    },
    Dancer {
        name: "sport",
        ground: Ground::Blue,
        eyes: |_| false,
        clips: &[
            clip!("calm", [5, 27, 48, 70, 92]),
            clip!("dance", [1, 16, 28, 40, 52, 65, 79, 92, 113]),
            clip!("bounce", [0, 15, 26, 37, 48, 59, 71, 84, 96, 116]),
            Clip {
                name: "jump",
                parts: &[("jump", 0, ALL)],
                beats: &[5, 17, 31, 41, 50, 60, 67, 74, 86, 97, 111],
                instead: &[(24, 25), (26, 27), (78, 77)],
            },
            Clip {
                name: "turn",
                parts: &[("turn-1", 0, 88), ("turn-2", 8, 87)],
                beats: &[3, 22, 37, 51, 66, 88, 105, 122, 137, 165],
                instead: &[],
            },
        ],
    },
];
