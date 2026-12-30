//! Media packs: imported images, GIFs and videos, pre-scaled to the display and
//! stored as a sequence of ready-to-send JPEG frames in one `.pvm` file.
//!
//! The daemon memory-maps the pack, so playback costs no heap memory and, when
//! no overlay is drawn on top, no decoding either: each frame goes to the
//! panel byte-for-byte.
//!
//! Layout (little-endian):
//!   b"PVM1"  u32 count  count × (u32 offset, u32 len, u32 delay_ms)  JPEG data…
//!   b"PVM2"  the same, with  u16 width  u16 height  u16 turn  u16 0  after count
//!
//! `turn` is how far the frames were already rotated clockwise for the wire.
//! PVM1 packs are 480×480 and upright.

use crate::Display;
use crate::render::{Canvas, codec};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

/// Size of the stored frames, and how far they are turned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: u16,
    pub height: u16,
    pub turn: u16,
}

impl Shape {
    const V1: Shape = Shape { width: 480, height: 480, turn: 0 };

    /// The shape of frames imported for a display that is mounted at `rotation`.
    /// The bar's are stored the way they go over the wire. The cooler's always
    /// were upright and stay so.
    pub fn of(display: Display, rotation: u16) -> Shape {
        let (w, h) = display.canvas(rotation);
        let turn = if display.is_cooler() { 0 } else { display.wire_rotation(rotation) };
        let (w, h) = if turn % 180 == 90 { (h, w) } else { (w, h) };
        Shape { width: w as u16, height: h as u16, turn }
    }

    /// Size of the picture once it is turned back upright.
    pub fn canvas(&self) -> (usize, usize) {
        let (w, h) = (self.width as usize, self.height as usize);
        if self.turn % 180 == 90 { (h, w) } else { (w, h) }
    }
}

pub struct MediaPack {
    map: memmap2::Mmap,
    index: Vec<(u32, u32, u32)>,
    pub shape: Shape,
}

impl MediaPack {
    pub fn open(path: &Path) -> io::Result<MediaPack> {
        let f = File::open(path)?;
        let map = unsafe { memmap2::Mmap::map(&f)? };
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a pv360 media pack");
        let rd = |o: usize| -> io::Result<u32> { map.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(bad) };
        let count = rd(4)? as usize;
        let (shape, start) = match &map[0..4] {
            b"PVM1" => (Shape::V1, 8),
            b"PVM2" => {
                let (size, turn) = (rd(8)?, rd(12)? as u16);
                (Shape { width: size as u16, height: (size >> 16) as u16, turn }, 16)
            }
            _ => return Err(bad()),
        };
        if count == 0 || count > 100_000 {
            return Err(bad());
        }
        let mut index = Vec::with_capacity(count);
        for i in 0..count {
            let base = start + i * 12;
            let (off, len, delay) = (rd(base)?, rd(base + 4)?, rd(base + 8)?);
            if off as usize + len as usize > map.len() {
                return Err(bad());
            }
            index.push((off, len, delay.max(10)));
        }
        // Frames are read sequentially; tell the kernel so it reads ahead.
        let _ = map.advise(memmap2::Advice::Sequential);
        Ok(MediaPack { map, index, shape })
    }

    /// Was this pack made for a w×h picture? The bar's are either for lying flat
    /// or for standing upright.
    pub fn check_size(&self, (w, h): (usize, usize)) -> Result<(), String> {
        let (pw, ph) = self.shape.canvas();
        if (pw, ph) == (w, h) { Ok(()) } else { Err(format!("it was imported for a {pw}×{ph} picture, not {w}×{h}; import it again")) }
    }

    /// Draw frame `i`, upright, over the whole canvas.
    pub fn decode(&self, i: usize, cv: &mut Canvas, scratch: &mut Vec<u8>) -> Result<(), String> {
        self.check_size((cv.w, cv.h))?;
        let (w, h) = (self.shape.width as usize, self.shape.height as usize);
        if self.shape.turn == 0 {
            return codec::decode_into(self.frame(i), &mut cv.px, w, h);
        }
        scratch.resize(w * h * 3, 0);
        codec::decode_into(self.frame(i), scratch, w, h)?;
        codec::rotate_into(scratch, &mut cv.px, w, h, 360 - self.shape.turn);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn frame(&self, i: usize) -> &[u8] {
        let (off, len, _) = self.index[i % self.index.len()];
        &self.map[off as usize..(off + len) as usize]
    }

    pub fn delay_ms(&self, i: usize) -> u32 {
        self.index[i % self.index.len()].2
    }

    pub fn duration_ms(&self) -> u64 {
        self.index.iter().map(|e| e.2 as u64).sum()
    }
}

/// Write a pack from (jpeg, delay_ms) frames, atomically.
pub fn write_pack(path: &Path, shape: Shape, frames: &[(Vec<u8>, u32)]) -> io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = io::BufWriter::new(File::create(&tmp)?);
        let mut head = Vec::new();
        head.extend_from_slice(if shape == Shape::V1 { b"PVM1" } else { b"PVM2" });
        head.extend_from_slice(&(frames.len() as u32).to_le_bytes());
        if shape != Shape::V1 {
            for v in [shape.width, shape.height, shape.turn, 0] {
                head.extend_from_slice(&v.to_le_bytes());
            }
        }
        f.write_all(&head)?;
        let mut off = head.len() + frames.len() * 12;
        for (data, delay) in frames {
            f.write_all(&(off as u32).to_le_bytes())?;
            f.write_all(&(data.len() as u32).to_le_bytes())?;
            f.write_all(&delay.to_le_bytes())?;
            off += data.len();
        }
        for (data, _) in frames {
            f.write_all(data)?;
        }
        f.flush()?;
    }
    std::fs::rename(&tmp, path)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MediaInfo {
    pub name: String,
    pub frames: usize,
    pub duration_ms: u64,
    pub bytes: u64,
    /// Width and height of the picture it was imported for.
    pub canvas: (usize, usize),
}

pub fn info(display: Display, name: &str) -> Option<MediaInfo> {
    let path = crate::paths::media_file(display, name);
    let p = MediaPack::open(&path).ok()?;
    let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Some(MediaInfo { name: name.to_string(), frames: p.len(), duration_ms: p.duration_ms(), bytes, canvas: p.shape.canvas() })
}

/// All media imported for a display, newest first.
pub fn list(display: Display) -> Vec<MediaInfo> {
    let mut v: Vec<(std::time::SystemTime, MediaInfo)> = std::fs::read_dir(crate::paths::media_dir(display))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension()? != "pvm" {
                return None;
            }
            let name = p.file_stem()?.to_string_lossy().into_owned();
            let mtime = e.metadata().ok()?.modified().ok()?;
            Some((mtime, info(display, &name)?))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|x| x.1).collect()
}

pub fn delete(display: Display, name: &str) -> io::Result<()> {
    std::fs::remove_file(crate::paths::media_file(display, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("pv360-{name}-{}", std::process::id()))
    }

    #[test]
    fn pack_roundtrip() {
        let dir = test_dir("pack");
        let p = dir.join("x.pvm");
        for shape in [Shape::of(Display::Cooler, 90), Shape::of(Display::Screen, 0), Shape::of(Display::Screen, 270)] {
            write_pack(&p, shape, &[(vec![1, 2, 3], 40), (vec![4, 5], 0)]).unwrap();
            let m = MediaPack::open(&p).unwrap();
            assert_eq!(m.shape, shape);
            assert_eq!(m.len(), 2);
            assert_eq!(m.frame(0), &[1, 2, 3]);
            assert_eq!(m.frame(1), &[4, 5]);
            assert_eq!(m.frame(2), &[1, 2, 3]);
            assert_eq!(m.delay_ms(0), 40);
            assert_eq!(m.delay_ms(1), 10);
        }
        // The cooler's packs keep the format that older versions read.
        write_pack(&p, Shape::of(Display::Cooler, 0), &[(vec![9], 40)]).unwrap();
        assert_eq!(std::fs::read(&p).unwrap()[..12], *b"PVM1\x01\0\0\0\x14\0\0\0");
        for junk in [&b""[..], b"PVM2", b"PVM2\x01\0\0\0", b"PVM1\xFF\xFF\0\0"] {
            std::fs::write(&p, junk).unwrap();
            assert!(MediaPack::open(&p).is_err());
        }
        std::fs::remove_dir_all(dir).ok();
    }

    /// Whatever way the bar is mounted, a stored frame is in wire format and
    /// decodes back to the upright picture.
    #[test]
    fn turned_frames_decode_upright() {
        use crate::config::{Config, Rgba};
        let dir = test_dir("turn");
        let p = dir.join("x.pvm");
        for rotation in [0, 90, 180, 270] {
            let mut cfg = Config::default_for(Display::Screen);
            cfg.rotation = rotation;
            let (w, h) = cfg.canvas();
            let mut cv = Canvas::new(w, h);
            // White block in the top-left corner.
            cv.rounded_rect(60.0, 60.0, 120.0, 120.0, 0.0, |_| Rgba::WHITE);
            let shape = Shape::of(Display::Screen, rotation);
            assert_eq!((shape.width, shape.height), (462, 1920));
            let jpeg = codec::Codec::default().encode(&cv, shape.turn, 100, &cfg.jpeg_format(None));
            write_pack(&p, shape, &[(jpeg, 40)]).unwrap();
            let pack = MediaPack::open(&p).unwrap();
            let mut out = Canvas::new(w, h);
            pack.decode(0, &mut out, &mut Vec::new()).unwrap();
            let at = |x: usize, y: usize| out.px[(y * w + x) * 3];
            assert!(at(50, 50) > 240 && at(w - 50, 50) < 15 && at(50, h - 50) < 15 && at(w - 50, h - 50) < 15, "{rotation}°");
            assert!(pack.decode(0, &mut Canvas::new(h, w), &mut Vec::new()).unwrap_err().contains("import it again"));
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
