//! The blurred, darkened picture that AIOStreams puts behind its pages, made from a title's art. The same steps and
//! numbers as its `packages/web/src/lib/artwork/wash.ts`, which a page without workers would run on its own thread.
use image::RgbaImage;
use image::imageops::{crop_imm, thumbnail};
use std::sync::LazyLock;

/// What the art is read at.
const GRID: (usize, usize) = (96, 54);
/// What the wash is drawn at, for the screen to stretch.
pub const SIZE: (usize, usize) = (320, 180);
const CELLS: usize = GRID.0 * GRID.1;

/// Three box passes of this radius are close to a Gaussian.
const RADIUS: usize = 8;
/// The mean brightness a wash is brought to, in linear light.
const MEAN: f64 = 0.045;
const GAIN: (f64, f64) = (0.08, 1.2);
/// Brightness the highlights roll off towards, so that no patch glares.
const WHITE: f64 = 0.2;
const SATURATION: f64 = 1.5;
const PANEL_LIGHTNESS: f64 = 0.1;
const PANEL_SATURATION: f64 = 0.32;
/// Of the grid's rows, those the tint is taken from.
const EDGE_ROWS: usize = 4;

const STEPS: usize = 4096;
const NOISE: usize = 64;

pub struct Wash {
    pub rgba: Vec<u8>,
    /// The colour along its bottom edge, as `#rrggbb`.
    pub tint: String,
    /// A dark, quiet shade of its overall colour.
    pub panel: String,
}

struct Tables {
    to_linear: [f32; 256],
    to_srgb: Vec<f32>,
    /// Triangular noise of one step either way, tiled.
    noise: Vec<f32>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let to_linear = std::array::from_fn(|i| {
        let c = i as f64 / 255.0;
        let linear = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        linear as f32
    });
    let to_srgb = (0..=STEPS).map(|i| {
        let c = i as f64 / STEPS as f64;
        let srgb = if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (255.0 * srgb) as f32
    });
    let mut seed = 0x9e37_79b9_u32;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        f64::from(seed) / 4_294_967_296.0
    };
    let noise = (0..NOISE * NOISE * 3).map(|_| {
        let first = random();
        (first - random()) as f32
    });
    Tables {
        to_linear,
        to_srgb: to_srgb.collect(),
        noise: noise.collect(),
    }
});

/// One box pass over `lines` lines of `length` cells, with the edges held.
fn pass(from: &[f32], to: &mut [f32], lines: (usize, usize), cells: (usize, usize)) {
    let ((lines, line_step), (length, step)) = (lines, cells);
    let scale = 1.0 / (2 * RADIUS + 1) as f64;
    for line in 0..lines {
        let base = line * line_step;
        let at = |i: usize| f64::from(from[base + i.min(length - 1) * step]);
        let mut sum = at(0) * (RADIUS + 1) as f64;
        for i in 1..=RADIUS {
            sum += at(i);
        }
        for i in 0..length {
            to[base + i * step] = (sum * scale) as f32;
            sum += at(i + RADIUS + 1) - at(i.saturating_sub(RADIUS));
        }
    }
}

fn blur(channel: &mut [f32], scratch: &mut [f32]) {
    let (width, height) = GRID;
    for _ in 0..3 {
        pass(channel, scratch, (height, width), (width, 1));
        pass(scratch, channel, (width, 1), (height, width));
    }
}

fn smoothstep(from: f64, to: f64, x: f64) -> f64 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hex(rgb: [f64; 3]) -> String {
    let [r, g, b] = rgb.map(|v| (v + 0.5).floor() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// A colour with its lightness set and its saturation capped, as HSL has them.
fn shade(rgb: [f64; 3]) -> String {
    let [r, g, b] = rgb.map(|v| v / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let range = max - min;
    let lightness = f64::midpoint(max, min);
    let (hue, saturation) = if range == 0.0 {
        (0.0, 0.0)
    } else {
        let hue = if max == r {
            ((g - b) / range + 6.0) % 6.0
        } else if max == g {
            (b - r) / range + 2.0
        } else {
            (r - g) / range + 4.0
        };
        let whole = range / (1.0 - (2.0 * lightness - 1.0).abs());
        (hue, whole.min(PANEL_SATURATION))
    };
    let reach = saturation * PANEL_LIGHTNESS.min(1.0 - PANEL_LIGHTNESS);
    hex([0.0, 8.0, 4.0].map(|n| {
        let k = (n + hue * 2.0) % 12.0;
        let part = (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        255.0 * (PANEL_LIGHTNESS - reach * part)
    }))
}

/// The middle of the art, as wide or as tall as it goes in the grid's shape.
fn read(art: &RgbaImage) -> RgbaImage {
    let (width, height) = (f64::from(art.width()), f64::from(art.height()));
    let scale = (GRID.0 as f64 / width).max(GRID.1 as f64 / height);
    let (part_width, part_height) = (GRID.0 as f64 / scale, GRID.1 as f64 / scale);
    let whole = |v: f64| v.max(0.0).round() as u32;
    let part = crop_imm(
        art,
        whole((width - part_width) / 2.0),
        whole((height - part_height) / 2.0),
        whole(part_width).max(1),
        whole(part_height).max(1),
    );
    thumbnail(&*part, GRID.0 as u32, GRID.1 as u32)
}

pub fn wash(art: &RgbaImage) -> Wash {
    let tables = &*TABLES;
    let grid = read(art);
    let mut channels: [Vec<f32>; 3] = std::array::from_fn(|c| {
        let pixels = grid.pixels();
        pixels.map(|p| tables.to_linear[p.0[c] as usize]).collect()
    });
    let mut scratch = vec![0.0; CELLS];
    for channel in &mut channels {
        blur(channel, &mut scratch);
    }
    let light = |[r, g, b]: [f64; 3]| 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let cell = |i: usize| std::array::from_fn(|c| f64::from(channels[c][i]));
    let mean = (0..CELLS).map(|i| light(cell(i))).sum::<f64>() / CELLS as f64;
    let gain = (MEAN / if mean == 0.0 { 1e-4 } else { mean }).clamp(GAIN.0, GAIN.1);

    let mut toned = vec![[0.0_f32; 3]; CELLS];
    let (mut edge, mut whole) = ([0.0; 3], [0.0; 3]);
    for y in 0..GRID.1 {
        // Darker towards the bottom, where rows and text sit, and a little at the sides.
        let fall = 1.0 - 0.3 * smoothstep(0.3, 1.0, y as f64 / (GRID.1 - 1) as f64);
        for x in 0..GRID.0 {
            let i = y * GRID.0 + x;
            let side = (2 * x) as f64 / (GRID.0 - 1) as f64 - 1.0;
            let dim = fall * (1.0 - 0.12 * side * side);
            let lit: [f64; 3] = cell(i).map(|v: f64| v * gain);
            let level = light(lit);
            let tone = 1.0 / (1.0 + level / WHITE);
            for c in 0..3 {
                let colour = (level + (lit[c] - level) * SATURATION).max(0.0) * tone;
                whole[c] += colour;
                if y >= GRID.1 - EDGE_ROWS {
                    edge[c] += colour;
                }
                toned[i][c] = (colour * dim) as f32;
            }
        }
    }
    // Before it is dimmed, which would leave the edge all but black.
    let srgb = |sum: [f64; 3], cells: usize| {
        sum.map(|v| {
            let step = (v / cells as f64 * STEPS as f64) as usize;
            f64::from(tables.to_srgb[step.min(STEPS)])
        })
    };
    Wash {
        rgba: draw(&toned, tables),
        tint: hex(srgb(edge, EDGE_ROWS * GRID.0)),
        panel: shade(srgb(whole, CELLS)),
    }
}

/// Drawn out to `SIZE` with noise, as a smooth dark gradient stretched across a screen shows its steps as bands.
fn draw(toned: &[[f32; 3]], tables: &Tables) -> Vec<u8> {
    /// The two cells a pixel lies between, and how far towards the second.
    fn between(i: usize, cells: usize, pixels: usize) -> (usize, usize, f64) {
        let at =
            ((i as f64 + 0.5) * cells as f64 / pixels as f64 - 0.5).clamp(0.0, (cells - 1) as f64);
        let first = at as usize;
        (first, (first + 1).min(cells - 1), at - first as f64)
    }
    let across: Vec<_> = (0..SIZE.0)
        .map(|x| {
            let (a, b, weight) = between(x, GRID.0, SIZE.0);
            (a, b, f64::from(weight as f32))
        })
        .collect();
    let mut rgba = Vec::with_capacity(SIZE.0 * SIZE.1 * 4);
    for y in 0..SIZE.1 {
        let (above, below, down) = between(y, GRID.1, SIZE.1);
        let (above, below) = (&toned[above * GRID.0..], &toned[below * GRID.0..]);
        for (x, &(a, b, along)) in across.iter().enumerate() {
            let noise = (y % NOISE * NOISE + x % NOISE) * 3;
            for c in 0..3 {
                let mix = |row: &[[f32; 3]]| {
                    let (a, b) = (f64::from(row[a][c]), f64::from(row[b][c]));
                    a + (b - a) * along
                };
                let (top, bottom) = (mix(above), mix(below));
                let level = (top + (bottom - top) * down).min(1.0);
                let colour = tables.to_srgb[(level * STEPS as f64) as usize];
                let colour = f64::from(colour) + f64::from(tables.noise[noise + c]);
                // As the page's bytes are stored: to the nearest, a half to the even one.
                rgba.push(colour.round_ties_even() as u8);
            }
            rgba.push(255);
        }
    }
    rgba
}
