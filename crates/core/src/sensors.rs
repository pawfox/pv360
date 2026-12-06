//! System sensors read straight from sysfs/procfs (and NVML for NVIDIA).
//!
//! Only the sensors the active layout references are read on each tick, so
//! a clock-only layout costs nothing here at all.
//!
//! Built-in ids:
//!   cpu.temp cpu.usage cpu.freq cpu.freq.max cpu.power
//!   gpu.temp gpu.usage gpu.power gpu.clock gpu.mem.clock gpu.fan
//!   gpu.vram.used gpu.vram.total gpu.vram.usage
//!   ram.usage ram.used ram.total swap.usage
//!   net.down net.up disk.read disk.write disk.root disk.home
//!   nvme.temp uptime load
//! plus every hwmon input as `hwmon/<chip>/<input>` (e.g. `hwmon/it8696/fan2`
//! for a pump on a Gigabyte board, if the it87 driver is loaded).

use crate::nvml::Nvml;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Unit {
    Celsius,
    Percent,
    MHz,
    Watts,
    Rpm,
    Volts,
    Bytes,
    BytesPerSec,
    Seconds,
    Load,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub value: f64,
    pub unit: Unit,
}

/// Latest value of every sampled sensor.
#[derive(Default, Debug, Clone)]
pub struct Readings {
    map: HashMap<String, Reading>,
}

impl Readings {
    pub fn get(&self, id: &str) -> Option<&Reading> {
        self.map.get(id)
    }
    pub fn value(&self, id: &str) -> Option<f64> {
        self.map.get(id).map(|r| r.value)
    }
    pub fn insert(&mut self, id: &str, r: Reading) {
        match self.map.get_mut(id) {
            Some(slot) => *slot = r,
            None => {
                self.map.insert(id.to_string(), r);
            }
        }
    }
    fn set(&mut self, id: &str, v: Option<f64>, unit: Unit) {
        match v {
            Some(value) if value.is_finite() => self.insert(id, Reading { value, unit }),
            _ => {
                self.map.remove(id);
            }
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Reading)> {
        self.map.iter()
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SensorInfo {
    pub id: String,
    pub label: String,
    pub unit: Unit,
    pub value: Option<f64>,
}

struct HwInput {
    id: String,
    label: String,
    path: PathBuf,
    unit: Unit,
    scale: f64,
}

#[derive(Clone)]
struct AmdGpu {
    dev: PathBuf,
    hwmon: Option<PathBuf>,
}

enum NvmlState {
    Untried,
    Unavailable,
    Ready(Nvml),
}

/// Built-in sensors and their labels (hwmon ones are discovered).
const BUILTIN: &[(&str, &str, Unit)] = &[
    ("cpu.temp", "CPU temperature", Unit::Celsius),
    ("cpu.usage", "CPU usage", Unit::Percent),
    ("cpu.freq", "CPU clock (avg)", Unit::MHz),
    ("cpu.freq.max", "CPU clock (fastest core)", Unit::MHz),
    ("cpu.power", "CPU package power", Unit::Watts),
    ("gpu.temp", "GPU temperature", Unit::Celsius),
    ("gpu.usage", "GPU usage", Unit::Percent),
    ("gpu.power", "GPU power", Unit::Watts),
    ("gpu.clock", "GPU core clock", Unit::MHz),
    ("gpu.mem.clock", "GPU memory clock", Unit::MHz),
    ("gpu.fan", "GPU fan", Unit::Percent),
    ("gpu.vram.used", "VRAM used", Unit::Bytes),
    ("gpu.vram.total", "VRAM total", Unit::Bytes),
    ("gpu.vram.usage", "VRAM usage", Unit::Percent),
    ("ram.usage", "RAM usage", Unit::Percent),
    ("ram.used", "RAM used", Unit::Bytes),
    ("ram.total", "RAM total", Unit::Bytes),
    ("swap.usage", "Swap usage", Unit::Percent),
    ("net.down", "Network download", Unit::BytesPerSec),
    ("net.up", "Network upload", Unit::BytesPerSec),
    ("disk.read", "Disk read", Unit::BytesPerSec),
    ("disk.write", "Disk write", Unit::BytesPerSec),
    ("disk.root", "Disk usage (/)", Unit::Percent),
    ("disk.home", "Disk usage (home)", Unit::Percent),
    ("nvme.temp", "NVMe temperature", Unit::Celsius),
    ("uptime", "Uptime", Unit::Seconds),
    ("load", "Load average (1 min)", Unit::Load),
];

pub struct Sensors {
    hwmon: Vec<HwInput>,
    hwmon_scanned: Option<Instant>,
    cpu_temp: Option<PathBuf>,
    nvme_temp: Option<PathBuf>,
    amd_gpu: Option<AmdGpu>,
    nvml: NvmlState,
    cpufreq: Vec<PathBuf>,
    rapl: Option<PathBuf>,
    disks: Vec<String>,
    cpu_prev: Option<(u64, u64)>,
    net_prev: Option<(Instant, u64, u64)>,
    disk_prev: Option<(Instant, u64, u64)>,
    rapl_prev: Option<(Instant, u64)>,
    history: HashMap<String, VecDeque<f32>>,
    pub readings: Readings,
    buf: String,
}

impl Default for Sensors {
    fn default() -> Self {
        Self::new()
    }
}

fn read_trim(path: &Path, buf: &mut String) -> bool {
    buf.clear();
    match fs::File::open(path) {
        Ok(mut f) => {
            use std::io::Read;
            f.read_to_string(buf).is_ok()
        }
        Err(_) => false,
    }
}

fn read_f64(path: &Path, buf: &mut String) -> Option<f64> {
    if read_trim(path, buf) { buf.trim().parse().ok() } else { None }
}

fn read_string(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

impl Sensors {
    pub fn new() -> Self {
        let mut s = Sensors {
            hwmon: Vec::new(),
            hwmon_scanned: None,
            cpu_temp: None,
            nvme_temp: None,
            amd_gpu: None,
            nvml: NvmlState::Untried,
            cpufreq: Vec::new(),
            rapl: None,
            disks: Vec::new(),
            cpu_prev: None,
            net_prev: None,
            disk_prev: None,
            rapl_prev: None,
            history: HashMap::new(),
            readings: Readings::default(),
            buf: String::with_capacity(4096),
        };
        s.discover();
        s
    }

    /// Find hwmon chips, the CPU temperature input, GPUs, disks.
    fn discover(&mut self) {
        self.hwmon.clear();
        self.cpu_temp = None;
        self.nvme_temp = None;
        let mut dirs: Vec<PathBuf> = fs::read_dir("/sys/class/hwmon").into_iter().flatten().flatten().map(|e| e.path()).collect();
        dirs.sort_by_key(|p| p.file_name().and_then(|n| n.to_str()).and_then(|n| n.trim_start_matches("hwmon").parse::<u32>().ok()).unwrap_or(0));
        let mut seen: HashMap<String, u32> = HashMap::new();
        let mut cpu_candidates: Vec<(u8, PathBuf)> = Vec::new();
        for dir in &dirs {
            let Some(chip) = read_string(&dir.join("name")) else { continue };
            let n = seen.entry(chip.clone()).or_insert(0);
            *n += 1;
            let chip_id = if *n == 1 { chip.clone() } else { format!("{chip}-{n}") };
            let mut entries: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
            entries.sort();
            for f in &entries {
                let (base, unit, scale) = if let Some(b) = f.strip_suffix("_input") {
                    if b.starts_with("temp") {
                        (b, Unit::Celsius, 1e-3)
                    } else if b.starts_with("fan") {
                        (b, Unit::Rpm, 1.0)
                    } else if b.starts_with("in") {
                        (b, Unit::Volts, 1e-3)
                    } else if b.starts_with("power") {
                        (b, Unit::Watts, 1e-6)
                    } else {
                        continue;
                    }
                } else if let Some(b) = f.strip_suffix("_average") {
                    if b.starts_with("power") && !entries.iter().any(|e| e == &format!("{b}_input")) {
                        (b, Unit::Watts, 1e-6)
                    } else {
                        continue;
                    }
                } else if f.starts_with("pwm") && f[3..].chars().all(|c| c.is_ascii_digit()) && f.len() > 3 {
                    (f.as_str(), Unit::Percent, 100.0 / 255.0)
                } else {
                    continue;
                };
                let label = read_string(&dir.join(format!("{base}_label"))).unwrap_or_else(|| base.to_string());
                let path = dir.join(f);
                if unit == Unit::Celsius {
                    let rank = match (chip.as_str(), label.as_str()) {
                        ("k10temp" | "zenpower", "Tctl") => 1,
                        ("k10temp" | "zenpower", "Tdie") => 0,
                        ("coretemp", l) if l.starts_with("Package") => 0,
                        ("k10temp" | "zenpower" | "coretemp", _) => 3,
                        ("cpu_thermal" | "soc_thermal", _) => 4,
                        _ => u8::MAX,
                    };
                    if rank != u8::MAX {
                        cpu_candidates.push((rank, path.clone()));
                    }
                    if chip == "nvme" && self.nvme_temp.is_none() {
                        self.nvme_temp = Some(path.clone());
                    }
                }
                self.hwmon.push(HwInput { id: format!("hwmon/{chip_id}/{base}"), label: format!("{chip_id} · {label}"), path, unit, scale });
            }
        }
        cpu_candidates.sort_by_key(|c| c.0);
        self.cpu_temp = cpu_candidates.into_iter().next().map(|c| c.1);

        self.cpufreq = fs::read_dir("/sys/devices/system/cpu")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                n.starts_with("cpu") && n[3..].chars().all(|c| c.is_ascii_digit()) && n.len() > 3
            })
            .map(|e| e.path().join("cpufreq/scaling_cur_freq"))
            .filter(|p| p.exists())
            .collect();

        self.amd_gpu = None;
        for card in fs::read_dir("/sys/class/drm").into_iter().flatten().flatten() {
            let name = card.file_name().to_string_lossy().to_string();
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let dev = card.path().join("device");
            if read_string(&dev.join("vendor")).as_deref() == Some("0x1002") && dev.join("gpu_busy_percent").exists() {
                let hwmon = fs::read_dir(dev.join("hwmon")).ok().and_then(|mut d| d.next()).and_then(|e| e.ok()).map(|e| e.path());
                self.amd_gpu = Some(AmdGpu { dev, hwmon });
                break;
            }
        }

        self.rapl = ["/sys/class/powercap/intel-rapl:0/energy_uj", "/sys/class/powercap/amd-rapl:0/energy_uj"]
            .iter()
            .map(PathBuf::from)
            .find(|p| fs::File::open(p).is_ok());

        self.disks = fs::read_dir("/sys/block")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join("device").exists())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        self.hwmon_scanned = Some(Instant::now());
    }

    fn nvml(&mut self) -> Option<&Nvml> {
        if let NvmlState::Untried = self.nvml {
            self.nvml = match Nvml::load() {
                Some(n) => {
                    log::info!("NVML: using {}", n.name);
                    NvmlState::Ready(n)
                }
                None => NvmlState::Unavailable,
            };
        }
        match &self.nvml {
            NvmlState::Ready(n) => Some(n),
            _ => None,
        }
    }

    pub fn gpu_name(&mut self) -> Option<String> {
        if let Some(n) = self.nvml() {
            return Some(n.name.clone());
        }
        self.amd_gpu.as_ref().map(|_| "AMD Radeon".to_string())
    }

    /// Every sensor that exists on this machine, with a fresh value.
    pub fn list_all(&mut self) -> Vec<SensorInfo> {
        let mut ids: Vec<String> = BUILTIN.iter().map(|b| b.0.to_string()).collect();
        ids.extend(self.hwmon.iter().map(|h| h.id.clone()));
        self.sample(&ids);
        let mut out: Vec<SensorInfo> = BUILTIN
            .iter()
            .filter_map(|(id, label, unit)| {
                let v = self.readings.value(id);
                // Hide built-ins this machine can't provide, except deltas that need two samples.
                let delta = matches!(*id, "cpu.usage" | "net.down" | "net.up" | "disk.read" | "disk.write" | "cpu.power");
                if v.is_none() && !(delta && self.has_source(id)) {
                    return None;
                }
                Some(SensorInfo { id: id.to_string(), label: label.to_string(), unit: *unit, value: v })
            })
            .collect();
        out.extend(self.hwmon.iter().map(|h| SensorInfo { id: h.id.clone(), label: h.label.clone(), unit: h.unit, value: self.readings.value(&h.id) }));
        out
    }

    fn has_source(&self, id: &str) -> bool {
        match id {
            "cpu.power" => self.rapl.is_some(),
            _ => true,
        }
    }

    pub fn label_of(&self, id: &str) -> Option<String> {
        BUILTIN.iter().find(|b| b.0 == id).map(|b| b.1.to_string()).or_else(|| self.hwmon.iter().find(|h| h.id == id).map(|h| h.label.clone()))
    }

    /// Read the given sensors into `self.readings`.
    pub fn sample<S: AsRef<str>>(&mut self, wanted: &[S]) {
        // Re-scan hwmon occasionally: drivers can load late (it87, nvme hotplug).
        if self.hwmon_scanned.is_none_or(|t| t.elapsed().as_secs() > 300) {
            self.discover();
        }
        let (mut stat, mut mem, mut gpu, mut net, mut disk, mut freq) = (false, false, false, false, false, false);
        for id in wanted {
            let id = id.as_ref();
            match id {
                "cpu.usage" => stat = true,
                "cpu.freq" | "cpu.freq.max" => freq = true,
                "ram.usage" | "ram.used" | "ram.total" | "swap.usage" => mem = true,
                "net.down" | "net.up" => net = true,
                "disk.read" | "disk.write" => disk = true,
                _ if id.starts_with("gpu.") => gpu = true,
                "cpu.temp" => {
                    let v = self.cpu_temp.clone().and_then(|p| read_f64(&p, &mut self.buf)).map(|v| v / 1000.0);
                    self.readings.set("cpu.temp", v, Unit::Celsius);
                }
                "nvme.temp" => {
                    let v = self.nvme_temp.clone().and_then(|p| read_f64(&p, &mut self.buf)).map(|v| v / 1000.0);
                    self.readings.set("nvme.temp", v, Unit::Celsius);
                }
                "cpu.power" => self.sample_rapl(),
                "disk.root" => {
                    let v = disk_usage("/");
                    self.readings.set("disk.root", v, Unit::Percent);
                }
                "disk.home" => {
                    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
                    let v = disk_usage(&home);
                    self.readings.set("disk.home", v, Unit::Percent);
                }
                "uptime" => {
                    let v =
                        read_trim(Path::new("/proc/uptime"), &mut self.buf).then(|| self.buf.split_whitespace().next().and_then(|s| s.parse().ok())).flatten();
                    self.readings.set("uptime", v, Unit::Seconds);
                }
                "load" => {
                    let v =
                        read_trim(Path::new("/proc/loadavg"), &mut self.buf).then(|| self.buf.split_whitespace().next().and_then(|s| s.parse().ok())).flatten();
                    self.readings.set("load", v, Unit::Load);
                }
                _ if id.starts_with("hwmon/") => {
                    if let Some(h) = self.hwmon.iter().find(|h| h.id == id) {
                        let v = read_f64(&h.path, &mut self.buf).map(|v| v * h.scale);
                        let (unit, idc) = (h.unit, h.id.clone());
                        self.readings.set(&idc, v, unit);
                    }
                }
                _ => {}
            }
        }
        if stat {
            self.sample_cpu_usage();
        }
        if freq {
            self.sample_freq();
        }
        if mem {
            self.sample_mem();
        }
        if net {
            self.sample_net();
        }
        if disk {
            self.sample_disk();
        }
        if gpu {
            self.sample_gpu();
        }
    }

    fn sample_cpu_usage(&mut self) {
        if !read_trim(Path::new("/proc/stat"), &mut self.buf) {
            return;
        }
        let Some(line) = self.buf.lines().next() else { return };
        let f: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
        if f.len() < 4 {
            return;
        }
        // user nice system idle iowait irq softirq steal
        let idle = f[3] + f.get(4).copied().unwrap_or(0);
        let total: u64 = f.iter().take(8).sum();
        if let Some((pi, pt)) = self.cpu_prev {
            let dt = total.saturating_sub(pt);
            if dt > 0 {
                let busy = 1.0 - (idle.saturating_sub(pi)) as f64 / dt as f64;
                self.readings.set("cpu.usage", Some((busy * 100.0).clamp(0.0, 100.0)), Unit::Percent);
            }
        }
        self.cpu_prev = Some((idle, total));
    }

    fn sample_freq(&mut self) {
        let (mut sum, mut n, mut max) = (0.0, 0, 0.0f64);
        for i in 0..self.cpufreq.len() {
            let p = self.cpufreq[i].clone();
            if let Some(v) = read_f64(&p, &mut self.buf) {
                sum += v;
                n += 1;
                max = max.max(v);
            }
        }
        if n > 0 {
            self.readings.set("cpu.freq", Some(sum / n as f64 / 1000.0), Unit::MHz);
            self.readings.set("cpu.freq.max", Some(max / 1000.0), Unit::MHz);
        }
    }

    fn sample_mem(&mut self) {
        if !read_trim(Path::new("/proc/meminfo"), &mut self.buf) {
            return;
        }
        let (mut total, mut avail, mut st, mut sf) = (None, None, None, None);
        for line in self.buf.lines() {
            let mut it = line.split_whitespace();
            let (Some(k), Some(v)) = (it.next(), it.next()) else { continue };
            let v: f64 = v.parse().unwrap_or(0.0) * 1024.0;
            match k {
                "MemTotal:" => total = Some(v),
                "MemAvailable:" => avail = Some(v),
                "SwapTotal:" => st = Some(v),
                "SwapFree:" => sf = Some(v),
                _ => {}
            }
        }
        if let (Some(t), Some(a)) = (total, avail) {
            self.readings.set("ram.total", Some(t), Unit::Bytes);
            self.readings.set("ram.used", Some(t - a), Unit::Bytes);
            self.readings.set("ram.usage", Some((t - a) / t * 100.0), Unit::Percent);
        }
        if let (Some(t), Some(f)) = (st, sf) {
            self.readings.set("swap.usage", (t > 0.0).then(|| (t - f) / t * 100.0), Unit::Percent);
        }
    }

    fn sample_net(&mut self) {
        if !read_trim(Path::new("/proc/net/dev"), &mut self.buf) {
            return;
        }
        let (mut rx, mut tx) = (0u64, 0u64);
        for line in self.buf.lines().skip(2) {
            let Some((name, rest)) = line.split_once(':') else { continue };
            let name = name.trim();
            if name == "lo" || ["veth", "docker", "br-", "virbr", "vnet", "tun", "tap"].iter().any(|p| name.starts_with(p)) {
                continue;
            }
            let f: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if f.len() >= 9 {
                rx += f[0];
                tx += f[8];
            }
        }
        let now = Instant::now();
        if let Some((t, prx, ptx)) = self.net_prev {
            let dt = now.duration_since(t).as_secs_f64();
            if dt > 0.05 {
                self.readings.set("net.down", Some(rx.saturating_sub(prx) as f64 / dt), Unit::BytesPerSec);
                self.readings.set("net.up", Some(tx.saturating_sub(ptx) as f64 / dt), Unit::BytesPerSec);
            }
        }
        self.net_prev = Some((now, rx, tx));
    }

    fn sample_disk(&mut self) {
        if !read_trim(Path::new("/proc/diskstats"), &mut self.buf) {
            return;
        }
        let (mut rd, mut wr) = (0u64, 0u64);
        for line in self.buf.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 || !self.disks.iter().any(|d| d == f[2]) {
                continue;
            }
            rd += f[5].parse::<u64>().unwrap_or(0);
            wr += f[9].parse::<u64>().unwrap_or(0);
        }
        let now = Instant::now();
        if let Some((t, prd, pwr)) = self.disk_prev {
            let dt = now.duration_since(t).as_secs_f64();
            if dt > 0.05 {
                self.readings.set("disk.read", Some(rd.saturating_sub(prd) as f64 * 512.0 / dt), Unit::BytesPerSec);
                self.readings.set("disk.write", Some(wr.saturating_sub(pwr) as f64 * 512.0 / dt), Unit::BytesPerSec);
            }
        }
        self.disk_prev = Some((now, rd, wr));
    }

    fn sample_rapl(&mut self) {
        let Some(p) = self.rapl.clone() else { return };
        let Some(e) = read_f64(&p, &mut self.buf) else { return };
        let e = e as u64;
        let now = Instant::now();
        if let Some((t, pe)) = self.rapl_prev {
            let dt = now.duration_since(t).as_secs_f64();
            if dt > 0.05 && e >= pe {
                self.readings.set("cpu.power", Some((e - pe) as f64 / 1e6 / dt), Unit::Watts);
            }
        }
        self.rapl_prev = Some((now, e));
    }

    fn sample_gpu(&mut self) {
        if let Some(n) = self.nvml() {
            let s = n.sample();
            let r = &mut self.readings;
            r.set("gpu.temp", s.temp, Unit::Celsius);
            r.set("gpu.usage", s.usage, Unit::Percent);
            r.set("gpu.power", s.power_w, Unit::Watts);
            r.set("gpu.clock", s.clock_mhz, Unit::MHz);
            r.set("gpu.mem.clock", s.mem_clock_mhz, Unit::MHz);
            r.set("gpu.fan", s.fan_pct, Unit::Percent);
            r.set("gpu.vram.used", s.mem_used, Unit::Bytes);
            r.set("gpu.vram.total", s.mem_total, Unit::Bytes);
            let pct = match (s.mem_used, s.mem_total) {
                (Some(u), Some(t)) if t > 0.0 => Some(u / t * 100.0),
                _ => None,
            };
            r.set("gpu.vram.usage", pct, Unit::Percent);
            return;
        }
        let Some(g) = self.amd_gpu.clone() else { return };
        let b = &mut self.buf;
        let usage = read_f64(&g.dev.join("gpu_busy_percent"), b);
        let used = read_f64(&g.dev.join("mem_info_vram_used"), b);
        let total = read_f64(&g.dev.join("mem_info_vram_total"), b);
        let (mut temp, mut power, mut clock, mut fan) = (None, None, None, None);
        if let Some(h) = &g.hwmon {
            temp = read_f64(&h.join("temp1_input"), b).map(|v| v / 1000.0);
            power = read_f64(&h.join("power1_average"), b).or_else(|| read_f64(&h.join("power1_input"), b)).map(|v| v / 1e6);
            clock = read_f64(&h.join("freq1_input"), b).map(|v| v / 1e6);
            fan = read_f64(&h.join("pwm1"), b).map(|v| v * 100.0 / 255.0);
        }
        let r = &mut self.readings;
        r.set("gpu.usage", usage, Unit::Percent);
        r.set("gpu.temp", temp, Unit::Celsius);
        r.set("gpu.power", power, Unit::Watts);
        r.set("gpu.clock", clock, Unit::MHz);
        r.set("gpu.fan", fan, Unit::Percent);
        r.set("gpu.vram.used", used, Unit::Bytes);
        r.set("gpu.vram.total", total, Unit::Bytes);
        let pct = match (used, total) {
            (Some(u), Some(t)) if t > 0.0 => Some(u / t * 100.0),
            _ => None,
        };
        r.set("gpu.vram.usage", pct, Unit::Percent);
    }

    /// Append the current value of each id to its history ring (for graphs).
    pub fn record_history(&mut self, ids: &[(String, usize)]) {
        self.history.retain(|k, _| ids.iter().any(|(id, _)| id == k));
        for (id, cap) in ids {
            let v = self.readings.value(id).map(|v| v as f32).unwrap_or(f32::NAN);
            let h = self.history.entry(id.clone()).or_insert_with(|| VecDeque::with_capacity(*cap));
            while h.len() >= *cap {
                h.pop_front();
            }
            h.push_back(v);
        }
    }

    pub fn history(&self, id: &str) -> Option<&VecDeque<f32>> {
        self.history.get(id)
    }

    /// Swap a sensor's history (e.g. sample data for theme thumbnails); returns the old one.
    pub fn replace_history(&mut self, id: &str, h: Option<VecDeque<f32>>) -> Option<VecDeque<f32>> {
        match h {
            Some(h) => self.history.insert(id.to_string(), h),
            None => self.history.remove(id),
        }
    }
}

fn disk_usage(path: &str) -> Option<f64> {
    let c = std::ffi::CString::new(path).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 || s.f_blocks == 0 {
        return None;
    }
    let total = s.f_blocks as f64;
    let free = s.f_bavail as f64;
    let used = total - s.f_bfree as f64;
    Some(used / (used + free) * 100.0)
}
