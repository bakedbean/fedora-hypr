//! The animated scene, on the wallpaper's own 640x400 grid (tools/gen-hypedora-wallpaper.py).
//!
//! Back to front: sky, stars and meteors, scenery (sun glow to wordmark), water, smoke, banks. The water
//! mirrors the rows above it as they are in this frame, so meteors are reflected too.

use crate::rng::Rng;

pub const W: usize = 640;
pub const H: usize = 400;
/// First row of the water.
pub const HORIZON: usize = 266;
/// The water moves at half the frame rate: calmer, and it is most of what the terminal redraws.
const WATER_EVERY: u32 = 2;
const DEPTH: usize = H - HORIZON;
const SUN_X: f32 = 452.0;

type Rgb = [f32; 3];
const WHITE: Rgb = [255.0, 246.0, 238.0];
const STAR_ARM: Rgb = [159.0, 180.0, 255.0];

/// A layer as `under * keep + add`.
struct Layer(Vec<(Rgb, f32)>);

struct Star {
    x: i32,
    y: i32,
    arm: i32,
    color: Rgb,
    phase: f32,
    /// Gone (it is, or was, a meteor) until it has faded back in at this time.
    back_at: f32,
}

struct Meteor {
    x: f32,
    y: f32,
    dir: (f32, f32),
    speed: f32,
    reach: f32,
    tail: f32,
    big: bool,
    color: Rgb,
    born: f32,
}

/// Seconds a star flares up in place before it shoots off.
const FLARE: f32 = 0.35;
/// Seconds a star takes to fade back in.
const FADE: f32 = 1.5;

/// The chimney's smoke, as in the generator's smoke(): left edge and width of each puff on its way up.
const PUFFS: [(f32, f32); 9] = [
    (70.0, 4.0),
    (71.0, 5.0),
    (73.0, 5.0),
    (72.0, 6.0),
    (75.0, 7.0),
    (78.0, 6.0),
    (80.0, 8.0),
    (83.0, 8.0),
    (85.0, 9.0),
];
/// Top row of the lowest puff; each next one is 4 higher.
const CHIMNEY: f32 = 142.0;
const SMOKE: Rgb = [185.0, 168.0, 255.0];
/// Puffs per second.
const PUFFING: f32 = 0.8;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Dark,
    Bright,
    Sun,
}

/// A horizontal streak on the water that opens, closes, and comes back elsewhere.
struct Dash {
    kind: Kind,
    row: usize,
    x: f32,
    len: f32,
    color: Rgb,
    start: f32,
    life: f32,
}

pub struct Scene {
    sky: Vec<Rgb>,
    scenery: Layer,
    foreground: Layer,
    stars: Vec<Star>,
    meteors: Vec<Meteor>,
    dashes: Vec<Dash>,
    /// Per water row: phase and speed of its own small jitter.
    jitter: Vec<(f32, f32)>,
    canvas: Vec<Rgb>,
    water: Vec<Rgb>,
    out: Vec<[u8; 3]>,
    rng: Rng,
    frame: u32,
    next_meteor: f32,
    heading: f32,
    turn_at: f32,
}

fn decode(bytes: &[u8], height: usize, channels: usize) -> Vec<u8> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .expect("asset header");
    let mut buf = vec![0; reader.output_buffer_size().expect("asset size")];
    let info = reader.next_frame(&mut buf).expect("asset data");
    assert_eq!(
        (info.width as usize, info.height as usize, info.line_size),
        (W, height, W * channels)
    );
    buf
}

fn layer(bytes: &[u8], height: usize) -> Layer {
    let px = decode(bytes, height, 4);
    let cell = |p: &[u8]| {
        let a = p[3] as f32 / 255.0;
        ([p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a], 1.0 - a)
    };
    Layer(px.chunks_exact(4).map(cell).collect())
}

impl Layer {
    fn over(&self, under: &mut [Rgb]) {
        for (u, (add, keep)) in under.iter_mut().zip(&self.0) {
            for c in 0..3 {
                u[c] = u[c] * keep + add[c];
            }
        }
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [0, 1, 2].map(|c| a[c] + (b[c] - a[c]) * t)
}

/// Blend `color` into the sky (rows above the horizon); anything outside is ignored.
fn plot(canvas: &mut [Rgb], x: i32, y: i32, color: Rgb, t: f32) {
    if (0..W as i32).contains(&x) && (0..HORIZON as i32).contains(&y) {
        let p = &mut canvas[y as usize * W + x as usize];
        *p = mix(*p, color, t.clamp(0.0, 1.0));
    }
}

impl Star {
    fn draw(&self, canvas: &mut [Rgb], t: f32) {
        let shown = ((t - self.back_at) / FADE).clamp(0.0, 1.0);
        if shown == 0.0 {
            return;
        }
        let twinkle = (t * (1.1 + self.phase * 0.3) + self.phase * 9.0).sin();
        let glow = shown * (0.8 + 0.2 * twinkle);
        if self.arm == 0 {
            plot(canvas, self.x, self.y, self.color, glow);
            return;
        }
        self.cross(canvas, self.arm, STAR_ARM, glow);
        self.cross(canvas, self.arm - 1, self.color, glow);
    }

    fn cross(&self, canvas: &mut [Rgb], arm: i32, color: Rgb, t: f32) {
        for i in -arm..=arm {
            plot(canvas, self.x + i, self.y, color, t);
            if i != 0 {
                plot(canvas, self.x, self.y + i, color, t);
            }
        }
    }
}

impl Meteor {
    fn travelled(&self, t: f32) -> f32 {
        (t - self.born - FLARE).max(0.0) * self.speed
    }

    fn done(&self, t: f32) -> bool {
        self.travelled(t) > self.reach + self.tail
    }

    fn draw(&self, canvas: &mut [Rgb], t: f32) {
        let age = t - self.born;
        if age < FLARE {
            // the star lights up before it lets go
            let f = age / FLARE;
            let arm = (f * if self.big { 5.0 } else { 3.0 }) as i32;
            let star = Star {
                x: self.x as i32,
                y: self.y as i32,
                arm,
                color: WHITE,
                phase: 0.0,
                back_at: 0.0,
            };
            star.cross(canvas, arm, mix(self.color, WHITE, 0.4), f);
            star.cross(canvas, arm / 2, WHITE, 1.0);
            return;
        }
        let gone = self.travelled(t);
        let head = gone.min(self.reach);
        // burning out: the head dims over the last part of its way, the tail catches up
        let power = ((self.reach - gone) / (self.reach * 0.3)).clamp(0.0, 1.0);
        let steps = (head - (gone - self.tail).max(0.0)).max(0.0) as i32;
        for i in (0..=steps).rev() {
            let at = head - i as f32;
            let k = (gone - at) / self.tail; // 0 at the head, 1 at the end of the tail
            let color = if k < 0.15 {
                mix(WHITE, self.color, k / 0.15 * 0.5)
            } else {
                mix(self.color, [122.0, 60.0, 255.0], k)
            };
            let light = (1.0 - k).powf(0.9) * (0.25 + 0.75 * power);
            let (x, y) = ((self.x + self.dir.0 * at) as i32, (self.y + self.dir.1 * at) as i32);
            plot(canvas, x, y, color, light);
            if self.big && k < 0.45 {
                plot(canvas, x, y + 1, color, light * 0.7);
            }
        }
        if power > 0.0 {
            let (x, y) = ((self.x + self.dir.0 * head) as i32, (self.y + self.dir.1 * head) as i32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                plot(canvas, x + dx, y + dy, WHITE, power);
            }
            if self.big {
                for (dx, dy) in [(-1, 0), (-1, 1), (2, 0), (2, 1), (0, -1), (1, -1), (0, 2), (1, 2)] {
                    plot(canvas, x + dx, y + dy, self.color, power * 0.8);
                }
            }
        }
    }
}

/// Puffs rise from the chimney, drift with the wind, widen and thin out.
fn smoke(canvas: &mut [Rgb], t: f32) {
    let top = (PUFFS.len() - 1) as f32;
    for i in 0..PUFFS.len() {
        let up = (i as f32 + t * PUFFING) % PUFFS.len() as f32;
        let (from, part) = (up as usize, up.fract());
        let ((x0, w0), (x1, w1)) = (PUFFS[from], PUFFS[(from + 1).min(PUFFS.len() - 1)]);
        // the higher, the more the wind has of it
        let sway = (t * 0.8 - up * 0.7).sin() * up * 0.35;
        let x = (x0 + (x1 - x0) * part + sway).round() as i32;
        let width = (w0 + (w1 - w0) * part).round() as i32;
        let y = (CHIMNEY - up * 4.0).round() as i32;
        let dense = (0.42 * (1.0 - up / top)).max(0.0) * (up / 0.4).min(1.0);
        for dy in 0..3 {
            for dx in 0..width {
                plot(canvas, x + dx, y + dy, SMOKE, dense);
            }
        }
    }
}

impl Dash {
    fn new(kind: Kind, t: f32, rng: &mut Rng) -> Self {
        let mut d = Dash {
            kind,
            row: 0,
            x: 0.0,
            len: 0.0,
            color: WHITE,
            start: 0.0,
            life: 1.0,
        };
        d.renew(t, rng);
        d
    }

    fn renew(&mut self, t: f32, rng: &mut Rng) {
        let near = if self.kind == Kind::Sun {
            rng.unit()
        } else {
            rng.unit().powf(0.8)
        };
        self.row = ((DEPTH as f32 * near) as usize).min(DEPTH - 1);
        let d = self.row as f32;
        if self.kind == Kind::Sun {
            // the sun's path: a column of glints, widest a third of the way down
            let half = 10.0 + 26.0 * (1.0 - (d / DEPTH as f32 - 0.35).abs());
            let spread = rng.unit() + rng.unit() + rng.unit() + rng.unit() - 2.0; // roughly normal
            self.len = rng.range(4.0, 20.0);
            self.x = SUN_X + spread * half;
            let pink = [[255.0, 111.0, 208.0], [255.0, 143.0, 220.0], [255.0, 176.0, 238.0]][rng.index(3)];
            self.color = pink.map(|c: f32| c * (1.0 - 0.45 * d / DEPTH as f32));
        } else {
            self.len = rng.range(4.0, 12.0) + d * 0.28;
            self.x = rng.range(-10.0, W as f32 + 10.0);
        }
        self.start = t;
        self.life = rng.range(0.9, 3.2);
    }

    fn draw(&self, row: &mut [Rgb], t: f32) {
        let open = ((t - self.start) / self.life * std::f32::consts::PI).sin().max(0.0);
        let half = self.len * open.sqrt() / 2.0;
        let (a, b) = (
            (self.x - half).round().max(0.0) as usize,
            (self.x + half).round().max(0.0) as usize,
        );
        for p in &mut row[a.min(W)..b.min(W)] {
            *p = match self.kind {
                Kind::Dark => [p[0] * 0.5 + 0.4, p[1] * 0.5 + 0.8, p[2] * 0.5 + 4.8],
                Kind::Bright => p.map(|c| (c * 1.4 + 6.0).min(255.0)),
                Kind::Sun => self.color,
            };
        }
    }
}

impl Scene {
    pub fn new(seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let sky: Vec<Rgb> = decode(include_bytes!("../assets/sky.png"), HORIZON, 3)
            .chunks_exact(3)
            .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
            .collect();
        let stars = include_str!("../assets/stars.txt")
            .lines()
            .map(|l| {
                let v: Vec<i32> = l.split_whitespace().map(|n| n.parse().expect("stars.txt")).collect();
                let color = [v[3] as f32, v[4] as f32, v[5] as f32];
                Star {
                    x: v[0],
                    y: v[1],
                    arm: v[2],
                    color,
                    phase: rng.range(0.0, 6.0),
                    back_at: -FADE,
                }
            })
            .collect();
        // dark swell under the glints, as in the wallpaper; a dash is open about half the time
        let mut dashes = Vec::new();
        for (kind, n) in [(Kind::Dark, 1300), (Kind::Bright, 850), (Kind::Sun, 290)] {
            for _ in 0..n {
                let mut d = Dash::new(kind, 0.0, &mut rng);
                d.start -= d.life * rng.unit();
                dashes.push(d);
            }
        }
        let jitter = (0..DEPTH).map(|_| (rng.range(0.0, 6.3), rng.range(1.5, 4.0))).collect();
        let heading = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
        Scene {
            sky,
            scenery: layer(include_bytes!("../assets/scenery.png"), HORIZON),
            foreground: layer(include_bytes!("../assets/foreground.png"), H),
            stars,
            meteors: Vec::new(),
            dashes,
            jitter,
            canvas: vec![[0.0; 3]; W * H],
            water: vec![[0.0; 3]; W * DEPTH],
            out: vec![[0; 3]; W * H],
            rng,
            frame: 0,
            next_meteor: 1.5,
            heading,
            turn_at: 14.0,
        }
    }

    /// Draw the scene at `t` seconds; `t` must not go backwards.
    pub fn render(&mut self, t: f32) -> &[[u8; 3]] {
        self.launch(t);
        self.canvas[..W * HORIZON].copy_from_slice(&self.sky);
        for s in &self.stars {
            s.draw(&mut self.canvas, t);
        }
        for m in &self.meteors {
            m.draw(&mut self.canvas, t);
        }
        self.scenery.over(&mut self.canvas[..W * HORIZON]);
        if self.frame.is_multiple_of(WATER_EVERY) {
            self.flow(t);
        }
        self.frame = self.frame.wrapping_add(1);
        self.canvas[W * HORIZON..].copy_from_slice(&self.water);
        // after the water (the cabin is not mirrored either), behind the acacia
        smoke(&mut self.canvas, t);
        self.foreground.over(&mut self.canvas);
        for (o, c) in self.out.iter_mut().zip(&self.canvas) {
            *o = c.map(|v| v.clamp(0.0, 255.0) as u8);
        }
        &self.out
    }

    /// Let go of a star now and then; its place in the sky stays empty for a while.
    fn launch(&mut self, t: f32) {
        self.meteors.retain(|m| !m.done(t));
        if t > self.turn_at {
            self.heading = -self.heading;
            self.turn_at = t + self.rng.range(10.0, 18.0);
        }
        if t < self.next_meteor {
            return;
        }
        let rng = &mut self.rng;
        // mostly single, sometimes a quick handful
        self.next_meteor = t + if rng.unit() < 0.3 {
            rng.range(0.08, 0.2)
        } else {
            rng.range(0.2, 0.75)
        };
        // one with room to cross the sky; the big ones would otherwise be a rare sight (10 of 240)
        let want_big = rng.unit() < 0.2;
        let heading = self.heading;
        let ready = |s: &&mut Star| {
            let run = if heading > 0.0 { W as i32 - s.x } else { s.x };
            (s.arm > 0) == want_big && t >= s.back_at + FADE && run > W as i32 / 3 && s.y < 130
        };
        let mut able: Vec<&mut Star> = self.stars.iter_mut().filter(ready).collect();
        if able.is_empty() {
            return;
        }
        let i = rng.index(able.len());
        let star = &mut able[i];
        let angle = rng.range(0.2, 0.55);
        let m = Meteor {
            x: star.x as f32,
            y: star.y as f32,
            dir: (heading * angle.cos(), angle.sin()),
            speed: rng.range(170.0, 320.0),
            reach: rng.range(240.0, 520.0),
            tail: if want_big {
                rng.range(100.0, 150.0)
            } else {
                rng.range(55.0, 100.0)
            },
            big: want_big,
            color: if want_big {
                STAR_ARM
            } else {
                mix(star.color, WHITE, 0.35)
            },
            born: t,
        };
        star.back_at = t + rng.range(4.0, 8.0);
        self.meteors.push(m);
    }

    /// The water: each row mirrors one above the horizon, shifted sideways by the swell.
    fn flow(&mut self, t: f32) {
        for d in 0..DEPTH {
            let (df, depth) = (d as f32, d as f32 / DEPTH as f32);
            let (phase, speed) = self.jitter[d];
            let swell = 0.75 * (df * 0.9 - t * 2.4).sin() + 0.45 * (df * 0.31 + t * 1.5).sin();
            let shift = ((1.0 + df * 0.045) * swell + 1.2 * (phase + t * speed).sin()).round() as i32;
            let bob = (0.02 * df * (df * 0.23 - t * 1.9).sin()).round() as i32;
            let from = (HORIZON as i32 - 1 - (df * 1.02) as i32 + bob).clamp(0, HORIZON as i32 - 1) as usize;
            let src = &self.canvas[from * W..(from + 1) * W];
            for (x, p) in self.water[d * W..(d + 1) * W].iter_mut().enumerate() {
                let mut c = src[(x as i32 - shift).clamp(0, W as i32 - 1) as usize];
                if c[0] > 200.0 {
                    // the sun goes pink in the water
                    let warm = ((c[0] - c[2]) / 40.0 + 0.5).clamp(0.0, 1.0);
                    c = mix(c, [255.0, 88.0, 200.0], 0.6 * warm);
                }
                let dim = 1.0 - 0.5 * depth;
                *p = [
                    c[0] * 0.80 * dim + 1.5,
                    c[1] * 0.62 * dim + 2.5,
                    c[2] * 0.88 * dim + 17.0,
                ];
            }
        }
        for dash in &mut self.dashes {
            if t >= dash.start + dash.life {
                dash.renew(t, &mut self.rng);
            }
            dash.draw(&mut self.water[dash.row * W..(dash.row + 1) * W], t);
        }
        for p in &mut self.water[..W] {
            *p = [p[0] * 0.4 + 21.0, p[1] * 0.4 + 81.0, p[2] * 0.4 + 115.0];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed(a: &[[u8; 3]], b: &[[u8; 3]], rows: std::ops::Range<usize>) -> usize {
        let cells = rows.start * W..rows.end * W;
        a[cells.clone()].iter().zip(&b[cells]).filter(|(a, b)| a != b).count()
    }

    #[test]
    fn the_reflection_moves_and_the_wordmark_does_not() {
        let mut s = Scene::new(1);
        let a = s.render(0.0).to_vec();
        s.render(0.5);
        let b = s.render(1.0).to_vec();
        // rows 200..266 hold the wordmark; no star reaches that low in the first second
        assert_eq!(changed(&a, &b, 200..HORIZON), 0);
        // rows 266..332 hold its reflection
        assert!(changed(&a, &b, HORIZON..332) > 5000);
    }

    #[test]
    fn smoke_rises_from_the_chimney_and_the_cabin_stands_still() {
        let mut s = Scene::new(1);
        let a = s.render(0.0).to_vec();
        let b = s.render(0.6).to_vec();
        let differs = |x: usize, y: usize| a[y * W + x] != b[y * W + x];
        let within = |xs: std::ops::Range<usize>, ys: std::ops::Range<usize>| {
            ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
                .filter(|&(x, y)| differs(x, y))
                .count()
        };
        assert!(within(64..100, 112..146) > 30);
        assert_eq!(within(62..98, 146..191), 0);
    }

    #[test]
    fn stars_leave_their_place_shoot_off_and_return() {
        let mut s = Scene::new(2);
        let (mut most, mut farthest, mut missing) = (0, 0.0f32, 0);
        for f in 0..30 * 60 {
            let t = f as f32 / 30.0;
            s.render(t);
            most = most.max(s.meteors.len());
            missing = missing.max(s.stars.iter().filter(|s| s.back_at > t).count());
            for m in &s.meteors {
                farthest = farthest.max(m.travelled(t).min(m.reach));
            }
        }
        assert!((2..=12).contains(&most), "{most} at once");
        assert!(farthest > W as f32 / 3.0);
        assert!((1..60).contains(&missing), "{missing} stars missing");
    }

    #[test]
    fn a_meteor_changes_the_sky_but_not_what_stands_before_it() {
        let m = Meteor {
            x: 600.0,
            y: 60.0,
            dir: (-0.8, 0.6),
            speed: 200.0,
            reach: 400.0,
            tail: 80.0,
            big: true,
            color: STAR_ARM,
            born: 0.0,
        };
        let mut s = Scene::new(3);
        let plain = s.render(0.0).to_vec();
        let mut s = Scene::new(3);
        s.meteors.push(m);
        let mut sky = 0;
        // twinkling is a function of time, so compare against a scene without it at the same time
        let mut quiet = Scene::new(3);
        for f in 0..45 {
            let t = f as f32 / 30.0;
            let (a, b) = (s.render(t).to_vec(), quiet.render(t).to_vec());
            sky = sky.max(changed(&a, &b, 0..HORIZON));
            let sun = 150 * W + 452;
            assert_eq!(a[sun], plain[sun]);
        }
        assert!(sky > 60, "{sky} cells");
    }
}
