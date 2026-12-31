//! Writes TIFF, and DNG (which is a TIFF with extra tags).

use std::io::{self, Write};

use tune_core::color::Space;

const ROWS: u32 = 64;

pub trait Sample: Copy {
    const BITS: u16;
    fn put(self, out: &mut Vec<u8>);
}

impl Sample for u8 {
    const BITS: u16 = 8;
    fn put(self, out: &mut Vec<u8>) {
        out.push(self);
    }
}

impl Sample for u16 {
    const BITS: u16 = 16;
    fn put(self, out: &mut Vec<u8>) {
        out.extend(self.to_le_bytes());
    }
}

struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    data: Vec<u8>,
}

fn bytes(tag: u16, v: &[u8]) -> Entry {
    Entry { tag, kind: 1, count: v.len() as u32, data: v.to_vec() }
}
fn text(tag: u16, s: &str) -> Entry {
    Entry { tag, kind: 2, count: s.len() as u32 + 1, data: [s.as_bytes(), &[0]].concat() }
}
fn short(tag: u16, v: &[u16]) -> Entry {
    Entry { tag, kind: 3, count: v.len() as u32, data: v.iter().flat_map(|x| x.to_le_bytes()).collect() }
}
fn long(tag: u16, v: &[u32]) -> Entry {
    Entry { tag, kind: 4, count: v.len() as u32, data: v.iter().flat_map(|x| x.to_le_bytes()).collect() }
}
fn fraction(tag: u16, kind: u16, v: &[f64]) -> Entry {
    let pairs = v.iter().flat_map(|x| [(x * 1e6).round() as i32, 1_000_000]);
    Entry { tag, kind, count: v.len() as u32, data: pairs.flat_map(|x| x.to_le_bytes()).collect() }
}
fn float(tag: u16, v: &[f32]) -> Entry {
    Entry { tag, kind: 11, count: v.len() as u32, data: v.iter().flat_map(|x| x.to_le_bytes()).collect() }
}

pub fn write_tiff<T: Sample>(
    out: &mut impl Write,
    size: (u32, u32),
    pixels: &[T],
    icc: &[u8],
) -> io::Result<()> {
    let profile = Entry { kind: 7, ..bytes(34675, icc) };
    let print = [fraction(282, 5, &[300.0]), fraction(283, 5, &[300.0]), short(296, &[2])];
    let extra = print.into_iter().chain([short(262, &[2]), profile]).collect();
    write(out, size, pixels, extra)
}

/// A "linear" DNG: the finished picture in linear light, not sensor data.
pub fn write_dng(
    out: &mut impl Write,
    size: (u32, u32),
    linear: &[u16],
    space: Space,
) -> io::Result<()> {
    // From XYZ (D65) to the picture's own red, green and blue.
    let matrix = match space {
        Space::Srgb => [
            3.2404542, -1.5371385, -0.4985314, -0.9692660, 1.8760108, 0.0415560, 0.0556434,
            -0.2040259, 1.0572252,
        ],
        Space::AdobeRgb => [
            2.0413690, -0.5649464, -0.3446944, -0.9692660, 1.8760108, 0.0415560, 0.0134474,
            -0.1183897, 1.0154096,
        ],
    };
    let extra = vec![
        short(262, &[34892]),
        text(271, "Color Tune"),
        text(272, "Color Tune"),
        bytes(50706, &[1, 4, 0, 0]),
        bytes(50707, &[1, 1, 0, 0]),
        text(50708, "Color Tune"),
        short(50714, &[0, 0, 0]),
        short(50717, &[65535; 3]),
        fraction(50721, 10, &matrix),
        fraction(50728, 5, &[1.0; 3]),
        fraction(50730, 10, &[0.0]),
        short(50778, &[21]),
        // The picture is finished: RAW programs should not add their own
        // contrast curve or black adjustment.
        text(50936, "Color Tune"),
        float(50940, &[0.0, 0.0, 1.0, 1.0]),
        long(51110, &[1]),
    ];
    write(out, size, linear, extra)
}

fn write<T: Sample>(
    out: &mut impl Write,
    (width, height): (u32, u32),
    pixels: &[T],
    extra: Vec<Entry>,
) -> io::Result<()> {
    let row = width as u64 * 3 * T::BITS as u64 / 8;
    let total = row * height as u64;
    if pixels.len() as u64 != width as u64 * height as u64 * 3 || total > 4_000_000_000 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "picture is too large for this format"));
    }
    let starts = (0..height).step_by(ROWS as usize);
    let offsets: Vec<u32> = starts.clone().map(|y| 8 + (row * y as u64) as u32).collect();
    let lengths: Vec<u32> = starts.map(|y| (row * ROWS.min(height - y) as u64) as u32).collect();
    let mut entries = extra;
    entries.extend([
        long(254, &[0]),
        long(256, &[width]),
        long(257, &[height]),
        short(258, &[T::BITS; 3]),
        short(259, &[1]),
        long(273, &offsets),
        short(274, &[1]),
        short(277, &[3]),
        long(278, &[ROWS]),
        long(279, &lengths),
        short(284, &[1]),
        text(305, "Color Tune"),
    ]);
    entries.sort_by_key(|e| e.tag);

    let padding = (total % 2) as u32;
    let directory = 8 + total as u32 + padding;
    out.write_all(b"II*\0")?;
    out.write_all(&directory.to_le_bytes())?;
    let mut buffer = Vec::with_capacity(1 << 16);
    for chunk in pixels.chunks(1 << 14) {
        buffer.clear();
        chunk.iter().for_each(|v| v.put(&mut buffer));
        out.write_all(&buffer)?;
    }
    out.write_all(&vec![0; padding as usize])?;

    out.write_all(&(entries.len() as u16).to_le_bytes())?;
    let mut at = directory + 2 + 12 * entries.len() as u32 + 4;
    let mut data = Vec::new();
    for mut e in entries {
        out.write_all(&e.tag.to_le_bytes())?;
        out.write_all(&e.kind.to_le_bytes())?;
        out.write_all(&e.count.to_le_bytes())?;
        if e.data.len() <= 4 {
            e.data.resize(4, 0);
            out.write_all(&e.data)?;
        } else {
            out.write_all(&at.to_le_bytes())?;
            e.data.resize(e.data.len().next_multiple_of(2), 0);
            at += e.data.len() as u32;
            data.extend(e.data);
        }
    }
    out.write_all(&[0; 4])?;
    out.write_all(&data)
}
