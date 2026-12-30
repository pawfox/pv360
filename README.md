# pv360

![The PV360 editor](docs/editor-layout.png)

A small, fast Linux driver and editor for two USB displays:

* the 480×480 LCD on the **Thermalright Peerless Vision 360** AIO coolers,
  including the ARGB White V2. Its USB ID is `87ad:70db`.
* the **YEAH MAGIC 9.16″** side screen (1920×462), which other brands sell as
  the "D92". See [YEAH MAGIC screen](#yeah-magic-screen).

Each display has its own section with its own layout, media and settings, and
each works without the other.

pv360 has two parts:

* **`pv360d`** runs in the background as a systemd user service and keeps the
  displays updated. It is written in Rust and links no libusb, OpenCV or Qt.
  The release binary is about 2 MB.
* **`pv360`** is the editor. With no arguments it opens the GUI; with a
  command it works as a CLI. You only need it open while you change things.

> **Status:** the cooler is confirmed working on a real Peerless Vision 360 ARGB
> White V2 (panel PM 4 / SUB 5). Other panel variants are untested. The USB
> protocol comes from the thermalright-trcc-linux project's work on this exact
> device. If the screen doesn't change, see [Troubleshooting](#troubleshooting).
>
> The YEAH MAGIC screen is **not confirmed on real hardware yet**. Its driver
> follows what several projects found out about the same panel under other
> names. It was compared with YEAH MAGIC's own Windows software and tested
> against a simulated screen.

## Features

* **Widgets:**
  * text with live values: clock, date, sensors, or any text you type
  * ring gauges and bar gauges, with gradients and warn/critical colours
  * history graphs
  * an analog clock
  * translucent cards
* **Backgrounds:** a solid colour, a linear or radial gradient, or your own
  **image, GIF, animated WebP/PNG, or video**. Videos need `ffmpeg`.
  * Media is converted once into frames of the display's own size, so playback
    costs almost nothing.
  * Playback speed and darkening are adjustable.
  * Dithered GIFs are smoothed on import, and text gets an outline so it
    stays readable. Both can be turned off.
* **Editor:**
  * The preview is live. Drag widgets around on it; they snap to the centre
    lines.
  * Arrow keys nudge the selected widget (hold Shift for 10 px steps).
  * Layers can be shown/hidden, reordered, duplicated and deleted.
  * You can drop files onto the window to import them.
* **7 built-in layouts for each display:** Dashboard, Big Clock, Temps, Graphs,
  Media + Clock and Minimal for both, plus Analog for the cooler and a Test Card
  for the YEAH MAGIC screen.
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
* **Off is dark:** pv360 switches off the cooler's USB port, because its
  backlight would shine through a black picture. The pump and fans don't use that
  port. Turning the screen back on takes a few seconds.
* **Temperature alert:** the screen edge glows or pulses when a sensor crosses
  a threshold. Hysteresis keeps it from flickering.
* **Display settings:** brightness, rotation (0/90/180/270), °C/°F, JPEG
  quality, maximum fps, sensor interval.
* **Background service:**
  * Hot-plug: the daemon waits for each display and reconnects if it's
    unplugged.
  * udev starts the service automatically when a display appears.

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
3. It installs udev rules (asks for sudo). They let your user talk to the
   displays without root, switch off the cooler's USB port, and start the service
   when a display is plugged in.
4. It enables and starts `pv360d.service` as a systemd user service.
5. It finishes by running `pv360 status`.

To remove it, run `./uninstall.sh`. Your themes and media are kept unless you
add `--purge`.

The USB cable from the cooler's pump block goes to an internal **USB 2.0
header** on the motherboard. The YEAH MAGIC screen takes a USB-C cable, or a
header with the adapter it comes with.

## YEAH MAGIC screen

![The YEAH MAGIC screen's section in the editor](docs/editor-screen.png)

This is **not a normal monitor**. It has no video input, so it never shows up in
your desktop's display settings. It takes pictures over USB, and pv360 draws
them. The panel is a HOTSPOTEK/MiraBox design called "D92"; upHere, MiraBox and
darkFlash sell it too.

### First use

1. Install pv360 as described above, then plug the screen in. Use a cable that
   carries data: many USB-C cables only charge.
2. After a few seconds it should show the Dashboard layout. If that is upside
   down, click 180° next to "Rotation" in the editor. That's all.
3. If nothing shows, ask pv360 what it sees:

   ```bash
   pv360 screen probe
   ```

   It says in plain words what it found and what to do about it. The editor's
   screen section does the same by itself.

YEAH MAGIC's own Windows software looks for this screen under the USB ID
`5548:1011`, so pv360 does too. It also knows the IDs that two other brands use
(`2100:0006` and `1800:3012`). It asks any other device of the same kind for its
firmware version and uses it if that says "D92". Until then it sends the device
nothing, because the same maker's keypads look alike. If yours isn't recognised
but is the screen, say so once, with the ID that `probe` shows:

```bash
pv360 screen use 1234:5678
```

If you own one, please open an issue with the output of `pv360 screen probe`:
nobody has confirmed the ID on a real one yet.

### Good to know

* **Upright or flat:** at rotation 90 or 270 the screen stands upright, and the
  built-in layouts have a version for that. A layout you changed yourself stays
  as it is. Images and videos are converted for one of the two, so import them
  again after turning the screen.
* **Test Card** is a built-in layout that shows which way is up, the edges, and
  whether the colours are right.
* **Brightness and off** use the backlight, so "off" is really dark.
* **When pv360d stops**, the screen restarts after about 8 seconds and shows the
  picture stored in it. Its firmware does that, and pv360 can't change it.
* **Video:** USB carries about 2 MB per second to this screen. Videos are
  imported at a quality that fits; very detailed ones skip some frames but keep
  their speed.
* **After using it in Windows:** YEAH MAGIC's software has an "extended screen"
  mode, in which the screen ignores the pictures pv360 sends. Unplugging it ends
  that, and so should `pv360 screen reconnect`.
* Some of the firmware's commands write to its flash memory. pv360 contains none
  of those.

## Use

Open **PV360** from your app menu, or run `pv360`. The switch at the top chooses
the display. Changes show on it straight away and are saved automatically.

```text
pv360 status                Daemon, cooler and screen status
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

The YEAH MAGIC screen has settings, layouts and media of its own:

```text
pv360 screen <command>      status, on, off, brightness, rotate, theme, themes,
                            import, media, snapshot or reconnect, as above
pv360 screen probe          Look for the screen on USB and say what was found
                            (--watch: wait for it to be plugged in)
pv360 screen use <id|auto>  Drive this USB device as the screen
```

For example, to make a GIF the cooler's background and a video the screen's:

```bash
pv360 import ~/Downloads/cat.gif
```

```bash
pv360 screen import ~/Videos/rain.mp4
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

These are the cooler's. The YEAH MAGIC screen has the same files in
`~/.config/pv360/screen/` and `~/.local/share/pv360/screen/`.

## Resource use

These were measured on the development machine (an AMD Zen CPU with an
RTX 5070). CPU figures are a percentage of **one core**. For the cooler:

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

The YEAH MAGIC screen has almost four times the pixels. These figures are for
driving a simulated one alone:

| Situation                                   | CPU    | RAM (RSS) |
| ------------------------------------------- | ------ | --------- |
| Screen not connected (waiting)              | ~0 %   | 4 MB      |
| Clock + temperatures (Minimal layout)       | ~0.3 % | 38 MB     |
| Dashboard with NVIDIA GPU stats             | ~0.9 % | 35 MB     |
| Video background on its own, 24 fps         | ~0.4 % | 48 MB     |
| Video 24 fps with a clock on top            | ~22 %  | 46 MB     |

Here is why it stays light:

* The daemon sleeps until the next thing that can change the picture: a
  sensor tick, a clock change, the next media frame, or a keepalive. It never
  busy-loops.
* Only the sensors your layout uses are read.
* Every frame is fingerprinted, so nothing is drawn or encoded unless what's
  shown actually changes. Gauges are quantised to what's visible.
* Imported media is stored as ready-to-send JPEGs and memory-mapped.
  A plain media background is passed straight through with no decoding.
* Frames with brightness or rotation applied are cached, up to 24 MB, so later
  loops cost nothing.
* Drawing is about 0.2–1.5 ms and JPEG encoding about 2–4 ms per update of the
  cooler, and about 1–3 ms and 6 ms for the YEAH MAGIC screen.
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

* **"permission denied"** or **"your user may not open"**: the udev rules aren't
  active. Run `./install.sh` again, or unplug and re-plug the display's USB cable
  (or reboot).
* **"panel not found"**: check that the cooler is listed:

  ```bash
  lsusb | grep -i 87ad
  ```

  If it isn't, check the internal USB header connection.
* **The cooler shows a glowing black picture when it is off**: `pv360 status` says
  why. Usually the udev rules are from an older version: run `./install.sh` again.
  Behind an internal USB hub, black is the best pv360 can do.
* **The cooler stays off without pv360**: its USB port stays off until pv360 or a
  reboot switches it on again. `./uninstall.sh` does that too.
* **The screen stays on the Thermalright logo**: run `pv360 status` and note
  the `PM`/`SUB` numbers. These identify the panel variant. Open an issue with
  them and the log. Known Peerless Vision values are 4/5, 4/7, 22/1 and 22/5.
* **The YEAH MAGIC screen shows nothing, or the maker's picture**: run
  `pv360 screen probe`. If it isn't found, try another cable first, then let
  pv360 watch while you plug it in:

  ```bash
  pv360 screen probe --watch
  ```

  If it says that pv360d is driving the screen but nothing shows, run
  `pv360 screen reconnect`. If that doesn't help, unplug it for a few seconds.
* **Its picture is upside down**: run `pv360 screen rotate 180`. Which way is up
  depends on how the screen is mounted, and YEAH MAGIC's own software starts out
  the other way round from pv360.
* **Its picture is garbled**: turn off "Colour at full resolution" in Settings if
  you had turned it on. If it was off, please open an issue with the output of
  `pv360 screen probe`.
* **Try without the service**: stop it and run the daemon by hand with debug
  logging.

  ```bash
  systemctl --user stop pv360d
  ```

  ```bash
  pv360d -v
  ```

* **Test without hardware**: dry-run mode writes every frame to
  `/tmp/pv/frame.jpg` (cooler) and `/tmp/pv/screen.jpg` (YEAH MAGIC screen)
  instead of sending it over USB.

  ```bash
  pv360d --dry-run /tmp/pv
  ```

## How it works

### Peerless Vision 360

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
4. **Off.** The firmware has commands for the backlight and other settings, but
   nobody knows their format, and Thermalright's own software doesn't use them.
   **Don't guess:** [one owner's panel](https://github.com/Lexonight1/thermalright-trcc-linux/issues/354)
   went dark for good. pv360 writes to the USB port's `disable` file in sysfs
   instead.

### YEAH MAGIC screen

The panel is a vendor-defined HID device (usage page `0xFFA0`) that never answers.
pv360 writes 1024-byte output reports to its `/dev/hidraw*` node.

1. **Start.** `DIS` turns the panel on, and `LIG` sets the backlight 450 ms later.
   This also revives a panel that has gone black. A reconnect that you ask for
   also sends `SCREEN 1`, which ends the Windows software's "extended screen"
   mode.
2. **Frames.** `DRA` and the total length make up a 32-byte header. A 462×1920
   baseline JPEG follows: the picture lying on its side, 4:2:0, at most 512 KiB.
   The next frame has to wait 4 ms, or the panel drops this one.
3. **Keepalive.** `CONNECT` goes out every 2 seconds. Without it, the device
   restarts itself.

[`crates/core/src/d92.rs`](crates/core/src/d92.rs) has the details.

### The code

Each display has a frame loop of its own, on its own thread, and they share
nothing. A display that is slow, missing or misbehaving can't hold up the other.

The project is a Cargo workspace:

```text
crates/core     protocols, config, sensors, renderer, media packs, importer, IPC types
crates/daemon   pv360d: USB drivers, frame loops, Unix-socket IPC server
crates/app      pv360: egui editor + CLI
```

The GUI and CLI talk to the daemon over JSON lines on
`$XDG_RUNTIME_DIR/pv360.sock`.

## Credits

* USB protocol details come from
  [thermalright-trcc-linux](https://github.com/Lexonight1/thermalright-trcc-linux)
  by Lexonight1, which reverse-engineered Thermalright's TRCC software.
* What is known about the YEAH MAGIC screen's protocol was worked out by
  [sub-screen-player](https://github.com/nomunomu0504/sub-screen-player),
  [CleanD92](https://github.com/nmx88/CleanD92),
  [U-Sidecar](https://github.com/chainsaid/U-Sidecar),
  [d92_driver](https://github.com/snus8bit/d92_driver),
  [SubScreen](https://github.com/ZERO28822/SubScreen) and
  [MiraLite](https://github.com/julian-schulte/MiraLite). pv360 uses their
  findings, not their code. YEAH MAGIC's USB ID and the meaning of `SCREEN` come
  from reading its Windows software, of which pv360 contains nothing.
* [OpenThermalright](https://github.com/francesco19772509-del/OpenThermalright)
  and
  [retro-aio-thermalright-hypervision-360](https://github.com/lFiziXl/retro-aio-thermalright-hypervision-360)
  were reviewed for ideas.
* The bundled fonts are Noto Sans and Noto Sans Mono (SIL OFL 1.1; see
  `crates/core/assets/fonts/OFL.txt`).

This project is not affiliated with or endorsed by Thermalright or YEAH MAGIC.

Licensed under the GNU GPL v3 or later (see `LICENSE`).
