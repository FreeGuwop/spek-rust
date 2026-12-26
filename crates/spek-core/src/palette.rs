use std::f32::consts::{FRAC_PI_2, PI};

use crate::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Palette {
    Rainbow,
    #[default]
    Heat,
    Greyscale,
}

impl Palette {
    pub const ALL: [Palette; 3] = [Palette::Rainbow, Palette::Heat, Palette::Greyscale];

    pub fn name(self) -> &'static str {
        match self {
            Palette::Rainbow => "Rainbow",
            Palette::Heat => "Heat",
            Palette::Greyscale => "Greyscale",
        }
    }

    /// The RGB colour for a level from 0 (quietest) to 1 (loudest).
    pub fn color(self, level: f32) -> [u8; 3] {
        let rgb = match self {
            Palette::Rainbow => rainbow(level),
            Palette::Heat => heat(level),
            Palette::Greyscale => [level; 3],
        };
        rgb.map(|value| (value * 255.0).round() as u8)
    }
}

/// A palette's colours in evenly spaced steps, for colouring many levels quickly.
pub struct ColorTable {
    colors: Vec<[u8; 3]>,
    range: Range,
}

impl ColorTable {
    const STEPS: usize = 2048;

    pub fn new(palette: Palette, range: Range) -> Self {
        let last = (Self::STEPS - 1) as f32;
        let colors = (0..Self::STEPS).map(|step| palette.color(step as f32 / last)).collect();
        Self { colors, range }
    }

    /// The colour for a level in dB.
    pub fn color(&self, level: f32) -> [u8; 3] {
        let level = (level - self.range.low) / (self.range.high - self.range.low);
        self.colors[(level.clamp(0.0, 1.0) * (Self::STEPS - 1) as f32).round() as usize]
    }
}

/// Modified version of Dan Bruton's algorithm:
/// <http://www.physics.sfasu.edu/astro/color/spectra.html>
fn rainbow(level: f32) -> [f32; 3] {
    let level = level * 0.6625;
    let rgb = if level < 0.15 {
        [(0.15 - level) / 0.225, 0.0, 1.0]
    } else if level < 0.275 {
        [0.0, (level - 0.15) / 0.125, 1.0]
    } else if level < 0.325 {
        [0.0, 1.0, (0.325 - level) / 0.05]
    } else if level < 0.5 {
        [(level - 0.325) / 0.175, 1.0, 0.0]
    } else {
        [1.0, (0.6625 - level) / 0.1625, 0.0]
    };
    // Fade to black at the quiet end.
    rgb.map(|value| value * (level / 0.1).min(1.0))
}

/// The default palette used by SoX and written by Rob Sykes.
fn heat(level: f32) -> [f32; 3] {
    let rise =
        |from: f32, to: f32| (((level - from) / (to - from)).clamp(0.0, 1.0) * FRAC_PI_2).sin();
    let blue =
        if level < 0.6 { 0.5 * (level / 0.6 * PI).sin() } else { ((level - 0.78) / 0.22).max(0.0) };
    [rise(0.13, 0.73), rise(0.6, 0.91), blue]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loudest_level_is_never_black() {
        assert_eq!(Palette::ALL.map(|p| p.color(1.0)), [[255, 0, 0], [255; 3], [255; 3]]);
    }

    #[test]
    fn a_table_spans_its_range() {
        let table = ColorTable::new(Palette::Greyscale, Range { low: -100.0, high: -50.0 });
        let shown = [-120.0, -100.0, -75.0, -50.0, 0.0].map(|level| table.color(level)[0]);
        assert_eq!(shown, [0, 0, 128, 255, 255]);
    }

    #[test]
    fn colors_match_the_original() {
        // Taken from spek_palette() in the original Spek, less its Rainbow colour for the loudest
        // level, which was black by mistake.
        let expected = include_str!("../tests/palettes.txt");
        for line in expected.lines() {
            let numbers: Vec<i32> = line.split(' ').map(|n| n.parse().unwrap()).collect();
            let palette = Palette::ALL[numbers[0] as usize];
            let color = palette.color(numbers[1] as f32 / 100.0);
            for (value, expected) in color.iter().zip(&numbers[2..]) {
                assert!((i32::from(*value) - expected).abs() <= 1, "{line}: {color:?}");
            }
        }
    }
}
