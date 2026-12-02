//! Harmor partial maps: the format of MobileDAW's `js/harmor/imagemap.js`
//! (`packMap`) and `native/engine/harmor.h`, kept byte-identical so maps are
//! interchangeable. A map is frames (time) x bins; per frame/bin an amplitude
//! (left/right), a frequency deviation in cents and a phase, plus residual
//! noise bands and a residual waveform.
//!
//! Packed layout (the sample-bank slots of MobileDAW; here plain buffers):
//! a 16-float header ([`MAP_MAGIC`], frames, bins, hop seconds, layout, base
//! MIDI note, lowest Hz, highest Hz), then frame-major data. Slot A =
//! amplitudes, B = deviation/phase, N = noise bands (layout 2), W = residual
//! waveform (layout 3).

/// Header magic (`MAP_MAGIC` in imagemap.js / `HM_MAP_MAGIC` in harmor.h).
pub const MAP_MAGIC: f32 = 4096.5;
/// Header length in floats (`MAP_HDR`).
pub const MAP_HDR: usize = 16;
/// Layout: bin = partial number.
pub const MAP_HARM: i32 = 0;
/// Layout: bin = log-frequency band.
pub const MAP_LOGF: i32 = 1;
/// Layout of the noise slot: frames x noise bands.
pub const MAP_NOISEB: i32 = 2;
/// Layout of the residual-waveform slot.
pub const MAP_WAVE: i32 = 3;
/// Most frames a map holds (resynth.js MAX_FRAMES).
pub const MAX_FRAMES: usize = 8192;
/// Most bins a map holds (`HM_MAXP`).
pub const MAX_BINS: usize = 516;

/// The residual noise of a map (map N): per frame, per band RMS.
#[derive(Clone, Debug, PartialEq)]
pub struct NoiseMap {
    pub bands: usize,
    pub flo: f32,
    pub fhi: f32,
    /// Mid (or left) band RMS, frame-major.
    pub n_l: Vec<f32>,
    /// Side (or right) band RMS; empty when mono.
    pub n_r: Vec<f32>,
    /// True when n_l/n_r are mid/side (header[5] = 1), as resynth writes.
    pub ms: bool,
}

/// The residual waveform of a map (map W): the non-harmonic remainder.
#[derive(Clone, Debug, PartialEq)]
pub struct WaveMap {
    pub sample_rate: f32,
    pub l: Vec<f32>,
    pub r: Vec<f32>,
}

/// One partial map (one Harmor image).
#[derive(Clone, Debug, PartialEq)]
pub struct PartialMap {
    pub frames: usize,
    pub bins: usize,
    /// Seconds per frame.
    pub hop: f32,
    /// MAP_HARM or MAP_LOGF.
    pub layout: i32,
    /// Base MIDI note of the analysis (0 = none).
    pub base: f32,
    pub flo: f32,
    pub fhi: f32,
    /// Left amplitudes, frame-major (frames x bins).
    pub a_l: Vec<f32>,
    /// Right amplitudes; empty = mono (a_l serves both).
    pub a_r: Vec<f32>,
    /// Frequency deviation in cents per partial; empty = none.
    pub dev: Vec<f32>,
    /// Phase in cycles per partial; empty = none.
    pub ph: Vec<f32>,
    pub noise: Option<NoiseMap>,
    pub wave: Option<WaveMap>,
}

/// A packed slot: left buffer (header + data) and the right buffer when the
/// map is stereo (its own header + data), as `packMap` returns them.
#[derive(Clone, Debug, PartialEq)]
pub struct PackedSlot {
    pub l: Vec<f32>,
    pub r: Option<Vec<f32>>,
}

/// The four packed slots of a map (B/N/W absent when the map lacks them).
#[derive(Clone, Debug, PartialEq)]
pub struct PackedMap {
    pub a: PackedSlot,
    pub b: Option<PackedSlot>,
    pub n: Option<PackedSlot>,
    pub w: Option<PackedSlot>,
}

fn header(
    frames: usize,
    bins: usize,
    hop: f32,
    layout: i32,
    base: f32,
    flo: f32,
    fhi: f32,
) -> Vec<f32> {
    let mut h = vec![0.0f32; MAP_HDR];
    h[0] = MAP_MAGIC;
    h[1] = frames as f32;
    h[2] = bins as f32;
    h[3] = hop;
    h[4] = layout as f32;
    h[5] = base;
    h[6] = flo;
    h[7] = fhi;
    h
}

fn slot(head: Vec<f32>, data: &[f32]) -> Vec<f32> {
    let mut v = head;
    v.extend_from_slice(data);
    v
}

impl PartialMap {
    /// Packs the map into its A/B/N/W slots, format-identical to `packMap`.
    pub fn pack(&self) -> PackedMap {
        let head = || {
            header(
                self.frames,
                self.bins,
                self.hop,
                self.layout,
                self.base,
                self.flo,
                self.fhi,
            )
        };
        let a = PackedSlot {
            l: slot(head(), &self.a_l),
            r: if self.a_r.is_empty() {
                None
            } else {
                Some(slot(head(), &self.a_r))
            },
        };
        let b = if self.dev.is_empty() {
            None
        } else {
            Some(PackedSlot {
                l: slot(head(), &self.dev),
                r: if self.ph.is_empty() {
                    None
                } else {
                    Some(slot(head(), &self.ph))
                },
            })
        };
        let n = self.noise.as_ref().map(|nz| {
            let head = || {
                let mut h = header(
                    self.frames,
                    nz.bands,
                    self.hop,
                    MAP_NOISEB,
                    0.0,
                    nz.flo,
                    nz.fhi,
                );
                h[5] = if nz.ms { 1.0 } else { 0.0 };
                h
            };
            PackedSlot {
                l: slot(head(), &nz.n_l),
                r: if nz.n_r.is_empty() {
                    None
                } else {
                    Some(slot(head(), &nz.n_r))
                },
            }
        });
        let w = self.wave.as_ref().map(|wv| {
            let head = || {
                let mut h = vec![0.0f32; MAP_HDR];
                h[0] = MAP_MAGIC;
                h[1] = wv.l.len() as f32;
                h[2] = if wv.r.is_empty() { 1.0 } else { 2.0 };
                h[3] = wv.sample_rate;
                h[4] = MAP_WAVE as f32;
                h
            };
            PackedSlot {
                l: slot(head(), &wv.l),
                r: if wv.r.is_empty() {
                    None
                } else {
                    Some(slot(head(), &wv.r))
                },
            }
        });
        PackedMap { a, b, n, w }
    }

    /// Reads a map back from its packed A (and optional B/N/W) slots; `None`
    /// when a header does not check out (the C++ `mapHeader` rules).
    pub fn unpack(
        a: &PackedSlot,
        b: Option<&PackedSlot>,
        n: Option<&PackedSlot>,
        w: Option<&PackedSlot>,
    ) -> Option<PartialMap> {
        let head = parse_header(&a.l)?;
        let (frames, bins) = (head.1, head.2);
        if frames < 1
            || !(1..=MAX_BINS).contains(&bins)
            || frames > MAX_FRAMES
            || frames * bins + MAP_HDR > a.l.len()
        {
            return None;
        }
        let data = |s: &PackedSlot| -> (Vec<f32>, Vec<f32>) {
            let l = s.l[MAP_HDR..MAP_HDR + frames * bins].to_vec();
            let r =
                s.r.as_ref()
                    .map(|r| r[MAP_HDR..MAP_HDR + frames * bins].to_vec())
                    .unwrap_or_default();
            (l, r)
        };
        let (a_l, a_r) = data(a);
        let (dev, ph) = match b {
            Some(b) => {
                let hb = parse_header(&b.l)?;
                if hb.1 != frames || hb.2 != bins {
                    (Vec::new(), Vec::new())
                } else {
                    data(b)
                }
            }
            None => (Vec::new(), Vec::new()),
        };
        let noise = n.and_then(|n| {
            let hn = parse_header(&n.l)?;
            let bands = hn.2;
            if hn.4 != MAP_NOISEB
                || !(1..=64).contains(&bands)
                || frames * bands + MAP_HDR > n.l.len()
            {
                return None;
            }
            Some(NoiseMap {
                bands,
                flo: hn.6,
                fhi: hn.7,
                n_l: n.l[MAP_HDR..MAP_HDR + frames * bands].to_vec(),
                n_r: n
                    .r
                    .as_ref()
                    .map(|r| r[MAP_HDR..MAP_HDR + frames * bands].to_vec())
                    .unwrap_or_default(),
                ms: n.l[5] == 1.0,
            })
        });
        let wave = w.and_then(|w| {
            if w.l.len() < MAP_HDR || (w.l[0] - MAP_MAGIC).abs() > 1e-3 || w.l[4] as i32 != MAP_WAVE
            {
                return None;
            }
            let count = w.l[1] as usize;
            if count < 1 || count + MAP_HDR > w.l.len() {
                return None;
            }
            Some(WaveMap {
                sample_rate: w.l[3].max(1000.0),
                l: w.l[MAP_HDR..MAP_HDR + count].to_vec(),
                r: w.r
                    .as_ref()
                    .map(|r| r[MAP_HDR..MAP_HDR + count].to_vec())
                    .unwrap_or_default(),
            })
        });
        Some(PartialMap {
            frames,
            bins,
            hop: head.3,
            layout: head.4,
            base: head.5,
            flo: head.6.max(1.0),
            fhi: head.7.max(head.6 * 1.01),
            a_l,
            a_r,
            dev,
            ph,
            noise,
            wave,
        })
    }

    /// The amplitude at (frame position, bin position), both interpolated
    /// (the C++ `mapAt`).
    pub fn at(data: &[f32], bins: usize, f0: usize, f1: usize, ff: f64, b: f64) -> f32 {
        if b < 0.0 || b > bins as f64 - 1.0 || data.is_empty() {
            return 0.0;
        }
        let j0 = b as usize;
        let j1 = (j0 + 1).min(bins - 1);
        let jf = b - j0 as f64;
        let (r0, r1) = (f0 * bins, f1 * bins);
        let v0 =
            f64::from(data[r0 + j0]) + (f64::from(data[r0 + j1]) - f64::from(data[r0 + j0])) * jf;
        let v1 =
            f64::from(data[r1 + j0]) + (f64::from(data[r1 + j1]) - f64::from(data[r1 + j0])) * jf;
        (v0 + (v1 - v0) * ff) as f32
    }
}

/// A slot header: (magic ok, frames, bins, hop, layout, base, flo, fhi).
type Header = (bool, usize, usize, f32, i32, f32, f32, f32);

fn parse_header(s: &[f32]) -> Option<Header> {
    if s.len() < MAP_HDR || (s[0] - MAP_MAGIC).abs() > 1e-3 {
        return None;
    }
    Some((
        true,
        s[1].round() as usize,
        s[2].round() as usize,
        s[3],
        s[4].round() as i32,
        s[5],
        s[6],
        s[7],
    ))
}

/// Builds a partial map from image pixels (a port of `buildImageMap`):
/// horizontal = time, vertical = partial (harmonic layout) or frequency
/// (log layout), brightness = amplitude (luminance -> gamma -> a dB range).
/// `rgba` is w*h*4 bytes. Stereo: the colour pans each pixel (red left,
/// blue right). The whole map is scaled once so its loudest frame is no
/// louder than a saw (harmonic layout only).
#[derive(Clone, Copy, Debug)]
pub struct ImageMapOpts {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
    pub layout: i32,
    pub frames: usize,
    pub bins: usize,
    pub gamma: f32,
    pub range_db: f32,
    pub stereo: bool,
    pub invert: bool,
    pub seconds: f32,
    pub flo: f32,
    pub fhi: f32,
}

impl Default for ImageMapOpts {
    fn default() -> Self {
        ImageMapOpts {
            x0: 0.0,
            x1: 1.0,
            y0: 0.0,
            y1: 1.0,
            layout: 0,
            frames: 0,
            bins: 0,
            gamma: 1.0,
            range_db: 60.0,
            stereo: false,
            invert: false,
            seconds: 2.0,
            flo: 40.0,
            fhi: 16000.0,
        }
    }
}

pub fn build_image_map(rgba: &[u8], w: usize, h: usize, o: &ImageMapOpts) -> PartialMap {
    let clamp = |x: f32, a: f32, b: f32| x.clamp(a, b);
    let (x0, y0) = (clamp(o.x0, 0.0, 1.0), clamp(o.y0, 0.0, 1.0));
    let x1 = clamp(o.x1, x0 + 1e-6, 1.0);
    let y1 = clamp(o.y1, y0 + 1e-6, 1.0);
    let layout = if o.layout == 1 { 1 } else { 0 };
    let frames = if o.frames > 0 {
        o.frames.min(4096)
    } else {
        (((x1 - x0) * w as f32) as usize).clamp(1, 1024)
    };
    let bins = if o.bins > 0 {
        o.bins.min(MAX_BINS)
    } else if layout == 1 {
        256
    } else {
        (((y1 - y0) * h as f32) as usize).clamp(1, MAX_BINS)
    };
    let gamma = if o.gamma > 0.0 { o.gamma } else { 1.0 };
    let range = if o.range_db > 0.0 { o.range_db } else { 60.0 };
    let n = frames * bins;
    let (mut a_l, mut a_r) = (vec![0.0f32; n], vec![0.0f32; n]);
    let px = |x: usize, y: usize, c: usize| -> f32 {
        rgba.get((y * w + x) * 4 + c).copied().unwrap_or(0) as f32 / 255.0
    };
    let sample = |fx: f32, fy: f32| -> [f32; 3] {
        let xa = (fx.floor() as i32).clamp(0, w as i32 - 1) as usize;
        let ya = (fy.floor() as i32).clamp(0, h as i32 - 1) as usize;
        let xb = (xa + 1).min(w - 1);
        let yb = (ya + 1).min(h - 1);
        let (tx, ty) = (
            clamp(fx - xa as f32, 0.0, 1.0),
            clamp(fy - ya as f32, 0.0, 1.0),
        );
        let mut out = [0.0; 3];
        for (c, v) in out.iter_mut().enumerate() {
            let t0 = px(xa, ya, c) + (px(xb, ya, c) - px(xa, ya, c)) * tx;
            let t1 = px(xa, yb, c) + (px(xb, yb, c) - px(xa, yb, c)) * tx;
            *v = t0 + (t1 - t0) * ty;
        }
        out
    };
    for f in 0..frames {
        let fx = (x0
            + (x1 - x0)
                * if frames == 1 {
                    0.5
                } else {
                    f as f32 / (frames - 1) as f32
                })
            * (w - 1) as f32;
        for j in 0..bins {
            let fy = (y1
                - (y1 - y0)
                    * if bins == 1 {
                        0.5
                    } else {
                        j as f32 / (bins - 1) as f32
                    })
                * (h - 1) as f32;
            let [r, g, b] = sample(fx, fy);
            let mut lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            if o.invert {
                lum = 1.0 - lum;
            }
            let v = lum.max(0.0).powf(gamma);
            let a = if v < 1.0 / 255.0 {
                0.0
            } else {
                10f32.powf((v - 1.0) * range / 20.0)
            };
            let idx = f * bins + j;
            if o.stereo {
                let pan = if r + b > 1e-6 { (b - r) / (r + b) } else { 0.0 };
                let an = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
                a_l[idx] = a * an.cos() * std::f32::consts::SQRT_2;
                a_r[idx] = a * an.sin() * std::f32::consts::SQRT_2;
            } else {
                a_l[idx] = a;
            }
        }
    }
    if layout == 0 {
        let mut mx = 0.0f32;
        for f in 0..frames {
            let mut e = 0.0f32;
            for j in 0..bins {
                let (l, r) = (
                    a_l[f * bins + j],
                    if o.stereo {
                        a_r[f * bins + j]
                    } else {
                        a_l[f * bins + j]
                    },
                );
                e += (l * l + r * r) / 4.0;
            }
            mx = mx.max(e);
        }
        if mx > 1.0 / 3.0 {
            let g = ((1.0 / 3.0) / mx).sqrt();
            for v in a_l.iter_mut().chain(a_r.iter_mut()) {
                *v *= g;
            }
        }
    }
    let secs = if o.seconds > 0.0 { o.seconds } else { 2.0 };
    PartialMap {
        frames,
        bins,
        hop: secs / frames as f32,
        layout,
        base: 0.0,
        flo: o.flo,
        fhi: o.fhi,
        a_l,
        a_r: if o.stereo { a_r } else { Vec::new() },
        dev: Vec::new(),
        ph: Vec::new(),
        noise: None,
        wave: None,
    }
}

/// Serializes a packed map for the disk cache (design §5.4): the project
/// stores only the source audio/image, never the map, so analysed maps are
/// cached on disk keyed by the source and rebuilt when the key changes.
pub fn packed_to_bytes(p: &PackedMap) -> Vec<u8> {
    let mut out = b"HMAP1\0".to_vec();
    let slot = |out: &mut Vec<u8>, s: &Option<PackedSlot>| match s {
        None => out.push(0),
        Some(s) => {
            out.push(1);
            out.push(u8::from(s.r.is_some()));
            out.extend_from_slice(&(s.l.len() as u64).to_le_bytes());
            for v in &s.l {
                out.extend_from_slice(&v.to_le_bytes());
            }
            if let Some(r) = &s.r {
                out.extend_from_slice(&(r.len() as u64).to_le_bytes());
                for v in r {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    };
    slot(&mut out, &Some(p.a.clone()));
    slot(&mut out, &p.b);
    slot(&mut out, &p.n);
    slot(&mut out, &p.w);
    out
}

/// The inverse of [`packed_to_bytes`].
pub fn packed_from_bytes(b: &[u8]) -> Option<PackedMap> {
    if !b.starts_with(b"HMAP1\0") {
        return None;
    }
    let mut at = 6usize;
    let take = |b: &[u8], at: &mut usize| -> Option<f32> {
        let v = f32::from_le_bytes(b.get(*at..*at + 4)?.try_into().ok()?);
        *at += 4;
        Some(v)
    };
    let slot = |b: &[u8], at: &mut usize| -> Option<Option<PackedSlot>> {
        let present = *b.get(*at)?;
        *at += 1;
        if present == 0 {
            return Some(None);
        }
        let has_r = *b.get(*at)? != 0;
        *at += 1;
        let read = |b: &[u8], at: &mut usize| -> Option<Vec<f32>> {
            let len = u64::from_le_bytes(b.get(*at..*at + 8)?.try_into().ok()?) as usize;
            *at += 8;
            let mut v = Vec::with_capacity(len);
            for _ in 0..len {
                v.push(take(b, at)?);
            }
            Some(v)
        };
        let l = read(b, at)?;
        let r = if has_r { Some(read(b, at)?) } else { None };
        Some(Some(PackedSlot { l, r }))
    };
    let a = slot(b, &mut at)??;
    let b2 = slot(b, &mut at)?;
    let n = slot(b, &mut at)?;
    let w = slot(b, &mut at)?;
    Some(PackedMap { a, b: b2, n, w })
}

/// The folder analysed maps are cached in (design §5.4: a user folder,
/// never the project). `HONEYDEW_HARMOR_CACHE` overrides it (tests use it);
/// otherwise it is `harmor-cache` inside Lemon Studio's per-user folder.
pub fn cache_dir() -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("HONEYDEW_HARMOR_CACHE") {
        return std::path::PathBuf::from(d);
    }
    if let Some(d) = std::env::var_os("OPENSTUDIO_USER_DIR") {
        return std::path::PathBuf::from(d).join("harmor-cache");
    }
    if let Some(h) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(h)
            .join(".config")
            .join("Lemon Studio")
            .join("harmor-cache");
    }
    std::env::temp_dir().join("harmor-cache")
}

/// The cache file of one source: the key is (kind, path, size, mtime,
/// quality, format version), as MobileDAW's render cache keys its maps
/// (path|size|opts|version).
pub fn cache_file(kind: &str, path: &std::path::Path, quality: u8) -> std::path::PathBuf {
    let meta = std::fs::metadata(path).ok();
    let (size, mtime) = match &meta {
        Some(m) => (
            m.len(),
            m.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos()),
        ),
        None => (0, 0),
    };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!(
        "harmor-map-v1|{kind}|{}|{size}|{mtime}|{quality}",
        path.display()
    )
    .bytes()
    {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    cache_dir().join(format!("{h:016x}.hmap"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_map() -> PartialMap {
        PartialMap {
            frames: 2,
            bins: 3,
            hop: 0.01,
            layout: MAP_HARM,
            base: 69.0,
            flo: 20.0,
            fhi: 20000.0,
            a_l: vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6],
            a_r: vec![0.6, 0.5, 0.4, 0.3, 0.2, 0.1],
            dev: vec![0.0; 6],
            ph: vec![0.25; 6],
            noise: Some(NoiseMap {
                bands: 2,
                flo: 40.0,
                fhi: 20000.0,
                n_l: vec![0.1; 4],
                n_r: vec![0.2; 4],
                ms: true,
            }),
            wave: Some(WaveMap {
                sample_rate: 44100.0,
                l: vec![0.0, 0.5, -0.5],
                r: vec![0.0, -0.5, 0.5],
            }),
        }
    }

    #[test]
    fn pack_unpack_round_trips_with_the_js_header() {
        let m = tiny_map();
        let p = m.pack();
        assert_eq!(p.a.l[0], MAP_MAGIC);
        assert_eq!(
            (p.a.l[1], p.a.l[2], p.a.l[4], p.a.l[5]),
            (2.0, 3.0, 0.0, 69.0)
        );
        assert_eq!(p.a.l.len(), MAP_HDR + 6);
        let back = PartialMap::unpack(&p.a, p.b.as_ref(), p.n.as_ref(), p.w.as_ref()).unwrap();
        assert_eq!(back, m);
        // A bad magic is refused, like the C++ mapHeader.
        let mut bad = p.a.clone();
        bad.l[0] = 0.0;
        assert!(PartialMap::unpack(&bad, None, None, None).is_none());
    }

    #[test]
    fn packed_bytes_round_trip() {
        let p = tiny_map().pack();
        let back = packed_from_bytes(&packed_to_bytes(&p)).unwrap();
        assert_eq!(back, p);
        assert!(packed_from_bytes(b"nope").is_none());
    }

    #[test]
    fn image_map_rows_are_partials_and_columns_time() {
        // 2x2 image: bottom row white (partial 1 loud), top row black.
        let rgba: Vec<u8> = vec![
            0, 0, 0, 255, 0, 0, 0, 255, // top row (y=0)
            255, 255, 255, 255, 255, 255, 255, 255, // bottom row (y=1)
        ];
        let m = build_image_map(
            &rgba,
            2,
            2,
            &ImageMapOpts {
                frames: 2,
                bins: 2,
                ..Default::default()
            },
        );
        assert_eq!((m.frames, m.bins, m.layout), (2, 2, 0));
        assert!(
            m.a_l[0] > 0.5,
            "partial 1 from the bottom row: {}",
            m.a_l[0]
        );
        assert_eq!(m.a_l[1], 0.0, "partial 2 from the black top row");
    }
}
