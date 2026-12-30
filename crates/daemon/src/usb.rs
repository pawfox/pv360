//! USB transport for the `87AD:70DB` panel, in pure Rust (nusb, no libusb).

use crate::port::Port;
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, In, Out};
use nusb::{Endpoint, MaybeFuture};
use pv360_core::ipc::Status;
use pv360_core::protocol::{self, PanelInfo};
use std::time::Duration;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(1000);
const WRITE_TIMEOUT: Duration = Duration::from_millis(3000);

pub struct Panel {
    out: Endpoint<Bulk, Out>,
    info: PanelInfo,
    port: Result<Port, String>,
    /// Reusable transfer buffers (one per 16 KiB chunk).
    pool: Vec<Buffer>,
    frame: Vec<u8>,
    // Keep the interface and device alive for as long as the endpoints are.
    _iface: nusb::Interface,
    _dev: nusb::Device,
}

/// Is the panel plugged in at all? (cheap: reads sysfs)
pub fn present() -> bool {
    nusb::list_devices().wait().map(|mut it| it.any(|d| d.vendor_id() == protocol::VID && d.product_id() == protocol::PID)).unwrap_or(false)
}

impl Panel {
    pub fn open() -> Result<Panel, String> {
        let di = nusb::list_devices()
            .wait()
            .map_err(|e| format!("USB enumeration failed: {e}"))?
            .find(|d| d.vendor_id() == protocol::VID && d.product_id() == protocol::PID)
            .ok_or_else(|| "panel not found (87ad:70db is not on the USB bus)".to_string())?;
        let port = Port::of(di.sysfs_path());
        let dev = di.open().wait().map_err(|e| {
            if e.kind() == nusb::ErrorKind::PermissionDenied {
                "permission denied opening 87ad:70db — install the udev rule (see README) and replug the cooler".to_string()
            } else {
                format!("opening 87ad:70db: {e}")
            }
        })?;
        if dev.active_configuration().map(|c| c.configuration_value()).unwrap_or(0) != 1 {
            let _ = dev.set_configuration(1).wait();
        }
        let iface =
            dev.detach_and_claim_interface(0).wait().map_err(|e| format!("claiming interface 0: {e} (is another program such as trcc using the panel?)"))?;

        let (mut ep_out, mut ep_in) = (0x01u8, 0x81u8);
        if let Some(desc) = iface.descriptor() {
            let bulk: Vec<u8> = desc.endpoints().filter(|e| e.transfer_type() == TransferType::Bulk).map(|e| e.address()).collect();
            if let Some(a) = bulk.iter().find(|a| *a & 0x80 == 0) {
                ep_out = *a;
            }
            if let Some(a) = bulk.iter().find(|a| *a & 0x80 != 0) {
                ep_in = *a;
            }
        }
        let mut out = iface.endpoint::<Bulk, Out>(ep_out).map_err(|e| format!("EP {ep_out:#04x}: {e}"))?;
        let mut inp = iface.endpoint::<Bulk, In>(ep_in).map_err(|e| format!("EP {ep_in:#04x}: {e}"))?;

        // The firmware occasionally ignores the first handshake right after
        // plug-in; the reference implementation retries after 500 ms.
        let mut last_err = String::new();
        for attempt in 0..3 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(500));
            }
            match handshake(&mut out, &mut inp) {
                Ok(info) => {
                    log::info!("panel: {} (PM={} SUB={}) on EP out {ep_out:#04x} / in {ep_in:#04x}", info.model_name(), info.pm, info.sub);
                    if !info.is_supported() {
                        return Err(format!("PM={} SUB={} is not a 480×480 panel; this build only drives the Peerless Vision 360 family", info.pm, info.sub));
                    }
                    return Ok(Panel { out, info, port, pool: Vec::new(), frame: Vec::with_capacity(128 * 1024), _iface: iface, _dev: dev });
                }
                Err(e) => last_err = e,
            }
        }
        // If a previous run died halfway through a frame, the firmware is still
        // waiting for the rest of it and swallows our handshakes. A USB reset
        // puts it back in a known state for the next attempt.
        drop((out, inp, iface));
        match dev.reset().wait() {
            Ok(()) => log::info!("panel did not answer; reset its USB connection"),
            Err(e) => log::warn!("panel did not answer and USB reset failed: {e}"),
        }
        Err(format!("handshake failed: {last_err}"))
    }
}

impl crate::panel::Panel for Panel {
    /// Send one JPEG frame: 64-byte header + payload in 16 KiB chunks, all
    /// queued at once so the transfer streams without gaps.
    fn send(&mut self, jpeg: &[u8]) -> Result<(), String> {
        self.frame.clear();
        self.frame.extend_from_slice(&protocol::frame_header(jpeg.len()));
        self.frame.extend_from_slice(jpeg);
        let chunks = self.frame.chunks(protocol::WRITE_CHUNK);
        let n = chunks.len();
        for chunk in chunks {
            let mut buf = self.pool.pop().unwrap_or_else(|| Buffer::new(protocol::WRITE_CHUNK));
            buf.clear();
            buf.extend_from_slice(chunk);
            self.out.submit(buf);
        }
        let mut result = Ok(());
        for _ in 0..n {
            match self.out.wait_next_complete(WRITE_TIMEOUT) {
                Some(c) => {
                    if let Err(e) = c.status {
                        result = Err(format!("bulk write: {e}"));
                    } else if c.actual_len < c.buffer.len() && result.is_ok() {
                        result = Err(format!("short bulk write ({} of {} bytes)", c.actual_len, c.buffer.len()));
                    }
                    if self.pool.len() < 32 {
                        self.pool.push(c.buffer);
                    }
                }
                None => {
                    self.out.cancel_all();
                    while self.out.pending() > 0 {
                        let _ = self.out.wait_next_complete(Duration::from_millis(500));
                    }
                    return Err("bulk write timed out".into());
                }
            }
        }
        result?;
        // Zero-length packet terminates a transfer that ends on a packet boundary.
        if self.frame.len().is_multiple_of(512) {
            let c = self.out.transfer_blocking(Buffer::new(0), WRITE_TIMEOUT);
            c.status.map_err(|e| format!("ZLP: {e}"))?;
        }
        Ok(())
    }

    fn port(&self) -> Option<Result<Port, String>> {
        Some(self.port.clone())
    }

    fn describe(&self, s: &mut Status) {
        s.model = Some(self.info.model_name().to_string());
        s.pm = Some(self.info.pm);
        s.sub = Some(self.info.sub);
    }
}

fn handshake(out: &mut Endpoint<Bulk, Out>, inp: &mut Endpoint<Bulk, In>) -> Result<PanelInfo, String> {
    let req = protocol::handshake_request();
    let c = out.transfer_blocking(Buffer::from(req.to_vec()), HANDSHAKE_TIMEOUT);
    c.status.map_err(|e| format!("write: {e}"))?;
    let c = inp.transfer_blocking(Buffer::new(protocol::HANDSHAKE_READ_LEN), HANDSHAKE_TIMEOUT);
    c.status.map_err(|e| format!("read: {e}"))?;
    let data = c.buffer.into_vec();
    log::debug!("handshake reply ({} bytes): {:02x?}", data.len(), &data[..data.len().min(64)]);
    protocol::parse_handshake(&data)
}
