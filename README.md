# pv360

![The PV360 editor](docs/editor-layout.png)

A small, fast Linux driver and editor for the 480×480 LCD on the
**Thermalright Peerless Vision 360** AIO coolers, including the ARGB White V2. The
screen's USB ID is `87ad:70db`.

It has two parts:

* **`pv360d`** runs in the background as a systemd user service and keeps the
  screen updated. It is written in Rust and links no libusb, OpenCV or Qt.
  The release binary is about 1.7 MB.
* **`pv360`** is the editor. With no arguments it opens the GUI; with a
  command it works as a CLI. You only need it open while you change things.

> **Status:** confirmed working on a real Peerless Vision 360 ARGB White V2
> (panel PM 4 / SUB 5). Other panel variants are untested. The USB protocol
> comes from the thermalright-trcc-linux project's work on this exact device.
> If the screen doesn't change, see [Troubleshooting](#troubleshooting).

## Features

* **Widgets:**
  * text with live values: clock, date, sensors, or any text you type
  * ring gauges and bar gauges, with gradients and warn/critical colours
  * history graphs
  * an analog clock
  * translucent cards
* **Backgrounds:** a solid colour, a linear or radial gradient, or your own
  **image, GIF, animated WebP/PNG, or video**. Videos need `ffmpeg`.
  * Media is converted once into pre-scaled 480×480 frames, so playback costs
    almost nothing.
  * Playback speed and darkening are adjustable.
  * Dithered GIFs are smoothed on import, and text gets an outline so it
    stays readable. Both can be turned off.
* **Editor:**
  * The preview is live. Drag widgets around on it; they snap to the centre
    lines.
  * Arrow keys nudge the selected widget (hold Shift for 10 px steps).
  * Layers can be shown/hidden, reordered, duplicated and deleted.
  * You can drop files onto the window to import them.
* **7 built-in layouts:** Dashboard, Big Clock, Analog, Temps, Graphs,
  Media + Clock, and Minimal.
* **Themes:** save your own themes, then import or export them as plain TOML
  files.
* **Sensors:**
  * CPU temp, usage, clock and power.
  * NVIDIA GPU (temp, usage, power, clocks, fan, VRAM) through NVML. AMD GPUs
    are read through amdgpu sysfs.
  * RAM, swap, network up/down, disk I/O, disk usage, NVMe temp, uptime and
    load.
  * Every hwmon sensor on the system, such as motherboard temps and fan or
    pump RPM if your board's driver exposes them.
* **Night mode:** dim or turn off the screen between two times.
* **Temperature alert:** the screen edge glows or pulses when a sensor crosses
  a threshold. Hysteresis keeps it from flickering.
* **Display settings:** brightness, rotation (0/90/180/270), °C/°F, JPEG
  quality, maximum fps, sensor interval.
* **Background service:**
  * Hot-plug: the daemon waits for the cooler and reconnects if it's
    unplugged.
  * udev starts the service automatically when the cooler appears.

The fans, pump and ARGB lighting on this cooler are wired to your
**motherboard**, not to this USB device. Control them in the BIOS (Smart Fan 6
on Gigabyte boards) or with OpenRGB.

## Install

You need Rust, from <https://rustup.rs>. `ffmpeg` is optional and is only used
for importing video.

```bash
git clone https://github.com/pawfox/pv360.git
cd pv360
./install.sh
```

The script does five things:

1. It builds an optimised release tuned for your CPU. Set `PORTABLE=1` for a
   generic build.
2. It installs `pv360d`, `pv360`, a desktop entry and an icon into `~/.local`.
3. It installs a udev rule (asks for sudo). The rule lets your user talk to
   the screen without root and starts the service when the cooler is plugged
   in.
4. It enables and starts `pv360d.service` as a systemd user service.
5. It finishes by running `pv360 status`.

To remove it, run `./uninstall.sh`. Your themes and media are kept unless you
add `--purge`.

The USB cable from the cooler's pump block goes to an internal **USB 2.0
header** on the motherboard.

## Use

Open **PV360** from your app menu, or run `pv360`. Changes show on the cooler
straight away and are saved automatically.

```text
pv360 status                Daemon + cooler status
pv360 on | off              Screen on / off
pv360 brightness <0-100>
pv360 rotate <0|90|180|270>
pv360 theme <name>          Apply a built-in layout or a saved theme
pv360 themes                List layouts and saved themes
pv360 import <file> [--name N] [--fit cover|contain|stretch] [--fps N]
pv360 media [<name>]        List imported media, or show one
pv360 sensors               List every sensor and its id
pv360 snapshot <out.jpg>    Save the frame currently on the cooler
pv360 reconnect             Re-open the USB connection
```

For example, to make a GIF the background:

```bash
pv360 import ~/Downloads/cat.gif
```

### Text templates

Any text widget can mix fixed text with placeholders:

| Placeholder       | Shows                                  |
| ----------------- | -------------------------------------- |
| `{cpu.temp}`      | `52°C`: the value with its unit        |
| `{cpu.temp:1}`    | `52.4°C`: one decimal                  |
| `{cpu.temp:n}`    | `52`: the number only                  |
| `{time:%H:%M:%S}` | any [strftime] format                  |
| `{time}` / `{date}` | `20:43` / `Sat 05 Dec`               |
| `{{` `}}`         | literal braces                         |

Run `pv360 sensors` (or open the Sensors tab) to see every id. Clicking an id
in the GUI copies it.

[strftime]: https://docs.rs/chrono/latest/chrono/format/strftime/index.html

### Files

| Path                            | What                                         |
| ------------------------------- | -------------------------------------------- |
| `~/.config/pv360/config.toml`   | Current layout and settings (hand-editable; the daemon reloads it) |
| `~/.config/pv360/themes/*.toml` | Saved themes                                 |
| `~/.local/share/pv360/media/`   | Imported media (`.pvm` frame packs)          |

## Resource use

These were measured on the development machine (an AMD Zen CPU with an
RTX 5070). CPU figures are a percentage of **one core**.

| Situation                                   | CPU    | RAM (RSS) |
| ------------------------------------------- | ------ | --------- |
| Cooler not connected (waiting)              | ~0.1 % | 4 MB      |
| Clock + CPU temp (Minimal layout)           | ~0.4 % | 8 MB      |
| Dashboard with NVIDIA GPU stats             | ~0.7 % | 28 MB¹    |
| GIF/video background on its own, 24 fps     | ~0.3 % | +mmap     |
| GIF 15 fps with clock/temp drawn on top     | ~6.5 % |           |
| Video 24 fps with clock/temp drawn on top   | ~12 %  |           |

¹ About 20 MB of that is NVIDIA's own NVML library. It is only loaded when a
GPU value is on screen. AMD GPUs are read from sysfs and add nothing.

Here is why it stays light:

* The daemon sleeps until the next thing that can change the picture: a
  sensor tick, a clock change, the next media frame, or a keepalive. It never
  busy-loops.
* Only the sensors your layout uses are read.
* Every frame is fingerprinted, so nothing is drawn or encoded unless what's
  shown actually changes. Gauges are quantised to what's visible.
* Imported media is stored as ready-to-send 480×480 JPEGs and memory-mapped.
  A plain media background is passed straight through with no decoding.
* Frames with brightness or rotation applied are cached, up to 24 MB, so later
  loops cost nothing.
* Drawing is about 0.2–1.5 ms and JPEG encoding about 2–4 ms per update.
* The daemon runs at nice 5 with idle I/O priority, and glibc is limited to
  one malloc arena.

The editor uses OpenGL, so it takes about 150 MB of RAM and about 1 % CPU
while open. Close it when you're done; the daemon keeps running.

## Troubleshooting

To see what the daemon is doing:

```bash
pv360 status
```

```bash
journalctl --user -u pv360d -f
```

* **"permission denied"**: the udev rule isn't active. Run `./install.sh`
  again, or unplug and re-plug the cooler's USB cable (or reboot).
* **"panel not found"**: check that the cooler is listed:

  ```bash
  lsusb | grep -i 87ad
  ```

  If it isn't, check the internal USB header connection.
* **The screen stays on the Thermalright logo**: run `pv360 status` and note
  the `PM`/`SUB` numbers. These identify the panel variant. Open an issue with
  them and the log. Known Peerless Vision values are 4/5, 4/7, 22/1 and 22/5.
* **Try without the service**: stop it and run the daemon by hand with debug
  logging.

  ```bash
  systemctl --user stop pv360d
  ```

  ```bash
  pv360d -v
  ```

* **Test without hardware**: dry-run mode writes every frame to
  `/tmp/pv/frame.jpg` instead of sending it over USB.

  ```bash
  pv360d --dry-run /tmp/pv
  ```

## How it works

The panel uses vendor interface 0 with bulk endpoints `0x01` (out) and
`0x81` (in).

1. **Handshake.** `pv360d` sends a 64-byte handshake (`12 34 56 78`…). The
   panel's 1024-byte reply carries its model numbers (PM and SUB).
2. **Frames.** Each frame is a 64-byte header followed by a 480×480 baseline
   JPEG (4:4:4). The header holds the magic, command 2, the width, the height
   and the length. Frames are written in 16 KiB chunks, with a zero-length
   packet when the size is a multiple of 512.
3. **Keepalive.** The panel falls back to its logo when frames stop, so the
   last frame is re-sent every 500 ms. This is configurable.

The project is a Cargo workspace:

```text
crates/core     protocol, config, sensors, renderer, media packs, importer, IPC types
crates/daemon   pv360d: USB driver, frame loop, Unix-socket IPC server
crates/app      pv360: egui editor + CLI
```

The GUI and CLI talk to the daemon over JSON lines on
`$XDG_RUNTIME_DIR/pv360.sock`.

## Credits

* USB protocol details come from
  [thermalright-trcc-linux](https://github.com/Lexonight1/thermalright-trcc-linux)
  by Lexonight1, which reverse-engineered Thermalright's TRCC software.
* [OpenThermalright](https://github.com/francesco19772509-del/OpenThermalright)
  and
  [retro-aio-thermalright-hypervision-360](https://github.com/lFiziXl/retro-aio-thermalright-hypervision-360)
  were reviewed for ideas.
* The bundled fonts are Noto Sans and Noto Sans Mono (SIL OFL 1.1; see
  `crates/core/assets/fonts/OFL.txt`).

This project is not affiliated with or endorsed by Thermalright.

Licensed under the GNU GPL v3 or later (see `LICENSE`).
