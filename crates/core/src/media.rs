//! Media packs: imported images, GIFs and videos, pre-scaled to 480×480 and
//! stored as a sequence of ready-to-send JPEG frames in one `.pvm` file.
//!
//! The daemon memory-maps the pack, so playback costs no heap memory and, when
//! no overlay is drawn on top, no decoding either: each frame goes to the
//! panel byte-for-byte.
//!
//! Layout (little-endian):
//!   b"PVM1"  u32 count  count × (u32 offset, u32 len, u32 delay_ms)  JPEG data…

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

const MAGIC: &[u8; 4] = b"PVM1";

pub struct MediaPack {
    map: memmap2::Mmap,
    index: Vec<(u32, u32, u32)>,
}

impl MediaPack {
    pub fn open(path: &Path) -> io::Result<MediaPack> {
        let f = File::open(path)?;
        let map = unsafe { memmap2::Mmap::map(&f)? };
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a pv360 media pack");
        if map.len() < 8 || &map[0..4] != MAGIC {
            return Err(bad());
        }
        let rd = |o: usize| -> io::Result<u32> { map.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(bad) };
        let count = rd(4)? as usize;
        if count == 0 || count > 100_000 {
            return Err(bad());
        }
        let mut index = Vec::with_capacity(count);
        for i in 0..count {
            let base = 8 + i * 12;
            let (off, len, delay) = (rd(base)?, rd(base + 4)?, rd(base + 8)?);
            if off as usize + len as usize > map.len() {
                return Err(bad());
            }
            index.push((off, len, delay.max(10)));
        }
        // Frames are read sequentially; tell the kernel so it reads ahead.
        let _ = map.advise(memmap2::Advice::Sequential);
        Ok(MediaPack { map, index })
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
pub fn write_pack(path: &Path, frames: &[(Vec<u8>, u32)]) -> io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = io::BufWriter::new(File::create(&tmp)?);
        f.write_all(MAGIC)?;
        f.write_all(&(frames.len() as u32).to_le_bytes())?;
        let mut off = 8 + frames.len() * 12;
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
}

pub fn info(name: &str) -> Option<MediaInfo> {
    let path = crate::paths::media_file(name);
    let p = MediaPack::open(&path).ok()?;
    Some(MediaInfo { name: name.to_string(), frames: p.len(), duration_ms: p.duration_ms(), bytes: std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) })
}

/// All imported media, newest first.
pub fn list() -> Vec<MediaInfo> {
    let mut v: Vec<(std::time::SystemTime, MediaInfo)> = std::fs::read_dir(crate::paths::media_dir())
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
            Some((mtime, info(&name)?))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|x| x.1).collect()
}

pub fn delete(name: &str) -> io::Result<()> {
    std::fs::remove_file(crate::paths::media_file(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_roundtrip() {
        let dir = std::env::temp_dir().join(format!("pv360-test-{}", std::process::id()));
        let p = dir.join("x.pvm");
        write_pack(&p, &[(vec![1, 2, 3], 40), (vec![4, 5], 0)]).unwrap();
        let m = MediaPack::open(&p).unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m.frame(0), &[1, 2, 3]);
        assert_eq!(m.frame(1), &[4, 5]);
        assert_eq!(m.frame(2), &[1, 2, 3]);
        assert_eq!(m.delay_ms(0), 40);
        assert_eq!(m.delay_ms(1), 10);
        std::fs::remove_dir_all(dir).ok();
    }
}
