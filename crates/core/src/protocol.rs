//! Wire protocol of the ChiZhu Tech `87AD:70DB` LCD used by the Thermalright
//! Peerless Vision 360 (and its V2 refresh).
//!
//! Reverse-engineered by the thermalright-trcc-linux project from
//! `USBLCDNEW.exe` (`ThreadSendDeviceData`). Summary:
//!
//! * Vendor interface 0, bulk EP 0x01 OUT / EP 0x81 IN.
//! * Handshake: 64-byte request `12 34 56 78 … [56]=01`, 1024-byte reply.
//!   `reply[24]` is the PM (product mode) byte and must be non-zero,
//!   `reply[36]` is the SUB byte.
//! * Frame: 64-byte header + JPEG payload, written in 16 KiB chunks, with a
//!   zero-length packet when the total length is a multiple of 512.
//! * The firmware falls back to its boot logo ~2–3 s after the last frame,
//!   so a static picture has to be re-sent periodically (keepalive).

/// USB vendor id of the panel (ChiZhu Tech "USBDISPLAY").
pub const VID: u16 = 0x87AD;
/// USB product id of the panel.
pub const PID: u16 = 0x70DB;

pub const WIDTH: u32 = 480;
pub const HEIGHT: u32 = 480;

pub const MAGIC: [u8; 4] = [0x12, 0x34, 0x56, 0x78];
pub const HANDSHAKE_LEN: usize = 64;
pub const HANDSHAKE_READ_LEN: usize = 1024;
pub const HEADER_LEN: usize = 64;
/// Header command: JPEG payload.
pub const CMD_JPEG: u32 = 2;
/// Bulk write chunk size, as used by the reference implementation.
pub const WRITE_CHUNK: usize = 16 * 1024;
/// TRCC never sends a JPEG of 450 000 bytes or more; firmware drops them.
pub const MAX_FRAME_BYTES: usize = 450_000;

/// PMs whose panel is not a 480×480 JPEG panel (other geometry or RGB565).
/// Everything else on this USB id resolves to the 480×480 base, exactly as
/// the vendor software's `FormCZTVInit(72, 2, pm, sub)` does.
const NON_480_PMS: &[u8] = &[5, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20, 32, 50, 63, 64, 65, 66, 68, 69];

/// The 64-byte device-info request.
pub fn handshake_request() -> [u8; HANDSHAKE_LEN] {
    let mut req = [0u8; HANDSHAKE_LEN];
    req[0..4].copy_from_slice(&MAGIC);
    req[56] = 0x01;
    req
}

/// What the panel told us about itself during the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PanelInfo {
    pub pm: u8,
    pub sub: u8,
}

impl PanelInfo {
    /// Marketing name, where an owner has confirmed which cooler reports it.
    pub fn model_name(&self) -> &'static str {
        match (self.pm, self.sub) {
            (4, 5) | (4, 7) | (22, 1) | (22, 5) => "Peerless Vision 360",
            (4, 1) => "Hyper Vision 360",
            (1, _) => "Grand Vision 360",
            _ if self.is_supported() => "Thermalright 480×480 LCD",
            _ => "Unsupported Thermalright LCD",
        }
    }

    /// True for every PM that the vendor software drives as a 480×480 JPEG panel.
    pub fn is_supported(&self) -> bool {
        !NON_480_PMS.contains(&self.pm)
    }
}

/// Validate a handshake reply.
pub fn parse_handshake(resp: &[u8]) -> Result<PanelInfo, String> {
    if resp.len() < 41 {
        return Err(format!("handshake reply too short ({} bytes)", resp.len()));
    }
    if resp[24] == 0 {
        return Err("handshake reply has PM=0 (panel not ready)".into());
    }
    Ok(PanelInfo { pm: resp[24], sub: resp[36] })
}

/// 64-byte frame header for a JPEG payload of `len` bytes.
pub fn frame_header(len: usize) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[0..4].copy_from_slice(&MAGIC);
    h[4..8].copy_from_slice(&CMD_JPEG.to_le_bytes());
    h[8..12].copy_from_slice(&WIDTH.to_le_bytes());
    h[12..16].copy_from_slice(&HEIGHT.to_le_bytes());
    h[56..60].copy_from_slice(&2u32.to_le_bytes());
    h[60..64].copy_from_slice(&(len as u32).to_le_bytes());
    h
}

/// Read a JPEG's `(width, height)` from its SOF segment without decoding it.
pub fn jpeg_dimensions(data: &[u8]) -> Option<(u16, u16)> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 9 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = data[i + 1];
        if m == 0xD8 || m == 0x01 || (0xD0..=0xD7).contains(&m) || m == 0xFF {
            i += if m == 0xFF { 1 } else { 2 };
            continue;
        }
        if (0xC0..0xD0).contains(&m) && ![0xC4, 0xC8, 0xCC].contains(&m) {
            let h = u16::from_be_bytes([data[i + 5], data[i + 6]]);
            let w = u16::from_be_bytes([data[i + 7], data[i + 8]]);
            return Some((w, h));
        }
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        i += 2 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_bytes_match_reference() {
        // Byte-for-byte the `_HANDSHAKE_PAYLOAD` of trcc's bulk_lcd.py.
        let req = handshake_request();
        assert_eq!(&req[0..4], &[0x12, 0x34, 0x56, 0x78]);
        assert_eq!(req[56], 1);
        assert_eq!(req.iter().filter(|b| **b != 0).count(), 5);
    }

    #[test]
    fn header_layout() {
        let h = frame_header(0x0001_2345);
        assert_eq!(&h[0..4], &MAGIC);
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(h[8..12].try_into().unwrap()), 480);
        assert_eq!(u32::from_le_bytes(h[12..16].try_into().unwrap()), 480);
        assert_eq!(u32::from_le_bytes(h[56..60].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(h[60..64].try_into().unwrap()), 0x0001_2345);
        assert!(h[16..56].iter().all(|b| *b == 0));
    }

    #[test]
    fn handshake_parse() {
        let mut r = vec![0u8; 1024];
        assert!(parse_handshake(&r).is_err());
        r[24] = 4;
        r[36] = 5;
        let info = parse_handshake(&r).unwrap();
        assert_eq!(info, PanelInfo { pm: 4, sub: 5 });
        assert_eq!(info.model_name(), "Peerless Vision 360");
        assert!(info.is_supported());
        assert!(!PanelInfo { pm: 32, sub: 0 }.is_supported());
        // An unknown future PM (e.g. a V2 revision) falls back to 480x480.
        assert!(PanelInfo { pm: 23, sub: 1 }.is_supported());
    }
}
