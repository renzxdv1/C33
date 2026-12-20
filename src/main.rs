use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOG_PATH: &str = "/data/local/tmp/irqtune.log";
const OVR_PATH: &str = "/data/local/tmp/irqtune.conf";
const APPOPS_PATH: &str = "/data/local/tmp/irqtune.appops";
const STATE_PATH: &str = "/data/local/tmp/irqtune.state";
const LOG_MAX: u64 = 256 * 1024;
const UNIBER_TARGET: &str = "/vendor/etc/uniber.conf";
const INTERRUPTS_PATH: &str = "/proc/interrupts";

const CPUCTL: &str = "/dev/cpuctl/top-app";
const CPUCTL_BG: &str = "/dev/cpuctl/background";
const CPUSET_TOP: &str = "/dev/cpuset/top-app/cpus";
const DDR_MIN: &str = "/sys/class/devfreq/scene-frequency/min_freq";
const DDR_MAX: &str = "/sys/class/devfreq/scene-frequency/max_freq";
const DDR_BACKDOOR: &str = "/sys/class/devfreq/scene-frequency/sprd-governor/backdoor";
const DDR_FORCE: &str = "/sys/class/devfreq/scene-frequency/sprd-governor/scaling_force_ddr_freq";
const MTX_MIN: &str = "/sys/class/devfreq/mtx-dvfs/min_freq";
const DPU_MIN: &str = "/sys/class/devfreq/dpu/min_freq";
const GPU_DIR: &str = "/sys/class/devfreq/23100000.gpu";
const MALI_PP: &str = "/sys/class/misc/mali0/device/power_policy";
const EAS_PATH: &str = "/proc/sys/kernel/sched_energy_aware";
const VM_SWAP: &str = "/proc/sys/vm/swappiness";
const VM_VFS: &str = "/proc/sys/vm/vfs_cache_pressure";
const TP_DIR: &str = "/proc/touchpanel";

const DEFAULT_PKGS: &str = "com.tencent.igfit com.pubg.krmobile com.tencent.ig \
com.pubg.imobile com.vng.pubgmobile com.rekoo.pubgm";

// app yang tidak pernah di-stop / dibiarkan hidup oleh bg_trim
const BG_ALLOW: &[&str] = &["whatsapp", "instagram", "telegram", "nekogram", "kotatogram"];
const BG_PROTECT: &[&str] = &[
    "termux", "kernelsu", "ksu", "magisk", "apatch", "lsposed", "zygisk", "hma", "encore",
    "gamelog", "irqtune", "webui", "inputmethod", "keyboard", "launcher",
];
// app sistem/Google yang ikut di-stop (nama paket yang benar)
const BG_KILL_SYS: &[&str] = &[
    "com.google.android.googlequicksearchbox",
    "com.android.vending",
    "com.android.chrome",
    "com.google.android.apps.photos",
    "com.google.android.apps.maps",
    "com.google.android.youtube",
    "com.google.android.apps.youtube.music",
    "com.google.android.apps.messaging",
];

// sysctl scheduler/vm ala Encore, hanya aktif selama game
const PARITY_LIST: &[(&str, &str)] = &[
    ("/proc/sys/kernel/sched_wakeup_granularity_ns", "1500000"),
    ("/proc/sys/kernel/sched_min_granularity_ns", "1000000"),
    ("/proc/sys/kernel/sched_migration_cost_ns", "50000"),
    ("/proc/sys/kernel/sched_nr_migrate", "32"),
    ("/proc/sys/kernel/sched_child_runs_first", "1"),
    ("/proc/sys/kernel/sched_autogroup_enabled", "0"),
    ("/proc/sys/vm/stat_interval", "15"),
    ("/proc/sys/vm/compaction_proactiveness", "0"),
];


extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
    fn setpriority(which: i32, who: u32, prio: i32) -> i32;
}

static STOP: AtomicBool = AtomicBool::new(false);
static TZ_OFF: AtomicI64 = AtomicI64::new(0);
static LOG_LOCK: Mutex<()> = Mutex::new(());
static ROOT: OnceLock<String> = OnceLock::new();

extern "C" fn on_term(_sig: i32) {
    STOP.store(true, Ordering::SeqCst);
}

fn install_signals() {
    let h: extern "C" fn(i32) = on_term;
    unsafe {
        signal(15, h as usize);
        signal(2, h as usize);
        signal(1, 1); // SIGHUP diabaikan
    }
}

// ---------------------------------------------------------------- util dasar

/// Prefix root palsu (env IRQTUNE_ROOT) supaya logika bisa dites di host.
fn rp(p: &str) -> String {
    let r = ROOT.get_or_init(|| env::var("IRQTUNE_ROOT").unwrap_or_default());
    format!("{}{}", r, p)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn init_tz() {
    if let Ok(o) = Command::new("date").arg("+%z").output() {
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if s.len() == 5 {
            let sign = if s.starts_with('-') { -1 } else { 1 };
            let h: i64 = s[1..3].parse().unwrap_or(0);
            let m: i64 = s[3..5].parse().unwrap_or(0);
            TZ_OFF.store(sign * (h * 3600 + m * 60), Ordering::SeqCst);
        }
    }
}

fn log(msg: &str) {
    let _g = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = rp(LOG_PATH);
    if fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > LOG_MAX {
        let _ = fs::write(&path, "");
    }
    let t = (now_secs() + TZ_OFF.load(Ordering::SeqCst)).rem_euclid(86400);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{:02}:{:02}:{:02} {}", t / 3600, (t % 3600) / 60, t % 60, msg);
    }
}

fn read_trim(p: &str) -> Option<String> {
    fs::read_to_string(rp(p)).ok().map(|s| s.trim().to_string())
}

fn exists(p: &str) -> bool {
    Path::new(&rp(p)).exists()
}

fn write_sys(p: &str, v: &str) -> bool {
    let full = rp(p);
    Path::new(&full).exists() && fs::write(&full, v).is_ok()
}

fn run_cmd(prog: &str, args: &[&str]) -> bool {
    Command::new(prog)
        .args(args)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn get_prop(name: &str) -> String {
    Command::new("getprop")
        .arg(name)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn active_bracket(raw: &str) -> Option<String> {
    raw.split_whitespace()
        .find_map(|t| t.strip_prefix('[').and_then(|x| x.strip_suffix(']')))
        .map(|s| s.to_string())
}

/// Nilai "efektif" sebuah node: token aktif kalau formatnya `a [b] c`,
/// token terakhir untuk node touchpanel, selain itu isi apa adanya.
fn snapshot(p: &str) -> Option<String> {
    let raw = read_trim(p)?;
    if let Some(b) = active_bracket(&raw) {
        return Some(b);
    }
    if p.starts_with(TP_DIR) {
        return raw.split_whitespace().last().map(|s| s.to_string());
    }
    Some(raw)
}

fn val_eq(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() < 1e-9,
        _ => false,
    }
}

fn matches(p: &str, want: &str) -> bool {
    snapshot(p).map_or(false, |s| val_eq(&s, want))
}

// ---------------------------------------------------------------- config

#[derive(Clone)]
struct Config {
    pkgs: Vec<String>,
    gpu_cpu: String,
    ufs_cpu: String,
    wifi_cpu: String,
    irq_pin: bool,
    uclamp_min: String,
    uclamp_lat: String,
    game_cpuset: bool,
    game_cpus: String,
    vm_tweaks: bool,
    quiet_printk: bool,
    ddr_game_min: String,
    ddr_game_max: String,
    ddr_backdoor: bool,
    mtx_game_min: String,
    dpu_game_min: String,
    gpu_game_min: String,
    gpu_game_max: String,
    eas_game_off: bool,
    encore_parity: bool,
    cpu_gov_game: String,
    cpuidle_off: bool,
    ufs_sched_game: String,
    ufs_ra_game: String,
    vm_game_swap: String,
    vm_game_vfs: String,
    shares_top: String,
    shares_bg: String,
    game_nice: i32,
    pre_game_clean: bool,
    pre_game_kill: bool,
    gpu_log_every: i64,
    bg_trim: bool,
    bg_appops: bool,
    bg_sweep: i64,
    bg_hold: i64,
    focus_grace: i64,
    tp_game: bool,
    tp_nolimit: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            pkgs: DEFAULT_PKGS.split_whitespace().map(String::from).collect(),
            gpu_cpu: "6".into(),
            ufs_cpu: "3".into(),
            wifi_cpu: "2".into(),
            irq_pin: true,
            uclamp_min: "80".into(),
            uclamp_lat: "1".into(),
            game_cpuset: true,
            game_cpus: "1-7".into(),
            vm_tweaks: true,
            quiet_printk: true,
            ddr_game_min: "1600".into(),
            ddr_game_max: "1600".into(),
            ddr_backdoor: true,
            mtx_game_min: "512000000".into(),
            dpu_game_min: "384000000".into(),
            gpu_game_min: "650000000".into(),
            gpu_game_max: String::new(),
            eas_game_off: true,
            encore_parity: true,
            cpu_gov_game: "performance".into(),
            cpuidle_off: true,
            ufs_sched_game: "none".into(),
            ufs_ra_game: "256".into(),
            vm_game_swap: "10".into(),
            vm_game_vfs: "50".into(),
            shares_top: "10240".into(),
            shares_bg: "128".into(),
            game_nice: -10,
            pre_game_clean: true,
            pre_game_kill: false,
            gpu_log_every: 60,
            bg_trim: true,
            bg_appops: true,
            bg_sweep: 15,
            bg_hold: 60,
            focus_grace: 30,
            tp_game: true,
            tp_nolimit: true,
        }
    }
}

impl Config {
    fn load() -> Self {
        Self::parse(&fs::read_to_string(rp(OVR_PATH)).unwrap_or_default())
    }

    fn parse(content: &str) -> Self {
        let mut c = Self::default();
        for raw in content.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once('=') else { continue };
            let val = v.trim().trim_matches('"').trim_matches('\'').trim();
            let on = matches!(val, "1" | "true" | "yes" | "on");
            match k.trim() {
                "GAME_PKGS" => {
                    let l: Vec<String> = val.split_whitespace().map(String::from).collect();
                    if !l.is_empty() {
                        c.pkgs = l;
                    }
                }
                "GPU_CPU" => c.gpu_cpu = val.into(),
                "UFS_CPU" => c.ufs_cpu = val.into(),
                "WIFI_CPU" => c.wifi_cpu = val.into(),
                "IRQ_PIN" => c.irq_pin = on,
                "UCLAMP_MIN" => c.uclamp_min = val.into(),
                "UCLAMP_LAT" => c.uclamp_lat = val.into(),
                "GAME_CPUSET" => c.game_cpuset = on,
                "GAME_CPUS" => c.game_cpus = val.into(),
                "VM_TWEAKS" => c.vm_tweaks = on,
                "QUIET_PRINTK" => c.quiet_printk = on,
                "DDR_GAME_MIN" => c.ddr_game_min = val.into(),
                "DDR_GAME_MAX" => c.ddr_game_max = val.into(),
                "DDR_BACKDOOR" => c.ddr_backdoor = on,
                "MTX_GAME_MIN" => c.mtx_game_min = val.into(),
                "DPU_GAME_MIN" => c.dpu_game_min = val.into(),
                "GPU_GAME_MIN" => c.gpu_game_min = val.into(),
                "GPU_GAME_MAX" => c.gpu_game_max = val.into(),
                "EAS_GAME_OFF" => c.eas_game_off = on,
                "ENCORE_PARITY" => c.encore_parity = on,
                "CPU_GOV_GAME" => c.cpu_gov_game = val.into(),
                "CPUIDLE_OFF" => c.cpuidle_off = on,
                "UFS_SCHED_GAME" => c.ufs_sched_game = val.into(),
                "UFS_RA_GAME" => c.ufs_ra_game = val.into(),
                "VM_GAME_SWAP" => c.vm_game_swap = val.into(),
                "VM_GAME_VFS" => c.vm_game_vfs = val.into(),
                "SHARES_TOP" => c.shares_top = val.into(),
                "SHARES_BG" => c.shares_bg = val.into(),
                "GAME_NICE" => {
                    if let Ok(n) = val.parse() {
                        c.game_nice = n;
                    }
                }
                "PRE_GAME_CLEAN" => c.pre_game_clean = on,
                "PRE_GAME_KILL" => c.pre_game_kill = on,
                "GPU_LOG_EVERY" => {
                    if let Ok(n) = val.parse() {
                        c.gpu_log_every = n;
                    }
                }
                "BG_TRIM" => c.bg_trim = on,
                "BG_APPOPS" => c.bg_appops = on,
                "BG_SWEEP" => {
                    if let Ok(n) = val.parse() {
                        c.bg_sweep = n;
                    }
                }
                "BG_HOLD" => {
                    if let Ok(n) = val.parse() {
                        c.bg_hold = n;
                    }
                }
                "FOCUS_GRACE" => {
                    if let Ok(n) = val.parse() {
                        c.focus_grace = n;
                    }
                }
                "TP_GAME" => c.tp_game = on,
                "TP_NOLIMIT" => c.tp_nolimit = on,
                _ => {}
            }
        }
        c
    }
}

/// Config dibaca ulang hanya kalau mtime file berubah (bukan tiap tick).
struct ConfigCache {
    cfg: Config,
    mtime: Option<SystemTime>,
    loaded: bool,
}

impl ConfigCache {
    fn new() -> Self {
        Self { cfg: Config::default(), mtime: None, loaded: false }
    }

    fn get(&mut self) -> &Config {
        let m = fs::metadata(rp(OVR_PATH)).and_then(|m| m.modified()).ok();
        if !self.loaded || m != self.mtime {
            self.cfg = Config::load();
            self.mtime = m;
            self.loaded = true;
        }
        &self.cfg
    }
}

// ---------------------------------------------------------------- engine

/// Menyimpan nilai asli tiap node sebelum ditimpa, memeriksa hasil tulis,
/// menulis ulang kalau ditimpa pihak lain (HAL/modul), dan memulihkan semuanya.
#[derive(Default)]
struct Engine {
    orig: BTreeMap<String, String>,
    // path -> (nilai yang ditulis, nilai yang diharapkan saat dibaca balik)
    want: BTreeMap<String, (String, String)>,
    drift_logged: u32,
}

impl Engine {
    fn apply(&mut self, p: &str, v: &str) -> bool {
        if v.is_empty() || !exists(p) {
            return false;
        }
        if !self.orig.contains_key(p) {
            if let Some(o) = snapshot(p) {
                self.orig.insert(p.to_string(), o);
            }
        }
        let wrote = write_sys(p, v);
        match snapshot(p) {
            Some(rb) if val_eq(&rb, v) => {
                self.want.insert(p.to_string(), (v.to_string(), rb));
                true
            }
            Some(rb) if self.orig.get(p).map_or(true, |o| !val_eq(o, &rb)) => {
                // kernel menormalkan nilainya (mis. satuan lain), anggap berhasil
                self.want.insert(p.to_string(), (v.to_string(), rb));
                true
            }
            _ => {
                if !wrote || self.orig.contains_key(p) {
                    log(&format!("ditolak: {} <- {}", p, v));
                }
                self.want.remove(p);
                false
            }
        }
    }

    fn persist(&self) {
        let path = rp(STATE_PATH);
        if self.orig.is_empty() {
            let _ = fs::remove_file(&path);
            return;
        }
        let body: String = self
            .orig
            .iter()
            .map(|(k, v)| format!("{}\t{}\n", k, v))
            .collect();
        let _ = fs::write(&path, body);
    }

    fn reassert(&mut self) {
        let items: Vec<(String, String, String)> = self
            .want
            .iter()
            .map(|(p, (w, e))| (p.clone(), w.clone(), e.clone()))
            .collect();
        for (p, w, e) in items {
            if !matches(&p, &e) {
                write_sys(&p, &w);
                if self.drift_logged < 100 {
                    self.drift_logged += 1;
                    log(&format!("ditimpa pihak lain, ditulis ulang: {}", p));
                }
            }
        }
    }

    fn restore(&mut self) -> usize {
        self.want.clear();
        let mut left = std::mem::take(&mut self.orig);
        for pass in 0..3 {
            if left.is_empty() {
                break;
            }
            let mut order: Vec<String> = Vec::new();
            for k in [DDR_FORCE, DDR_BACKDOOR] {
                if left.contains_key(k) {
                    order.push(k.to_string());
                }
            }
            for k in left.keys() {
                if k != DDR_FORCE && k != DDR_BACKDOOR {
                    order.push(k.clone());
                }
            }
            for k in order {
                let v = left[&k].clone();
                write_sys(&k, &v);
                if matches(&k, &v) {
                    left.remove(&k);
                }
            }
            if pass < 2 && !left.is_empty() {
                thread::sleep(Duration::from_millis(150));
            }
        }
        for k in left.keys() {
            log(&format!("GAGAL dipulihkan: {}", k));
        }
        let n = left.len();
        self.orig = left;
        self.persist();
        n
    }
}

/// Dipanggil saat start / `irqtune restore`: pulihkan sisa state dari daemon yang mati mendadak.
fn recover_state() -> usize {
    let Ok(txt) = fs::read_to_string(rp(STATE_PATH)) else { return 0 };
    let mut e = Engine::default();
    for l in txt.lines() {
        if let Some((p, v)) = l.split_once('\t') {
            e.orig.insert(p.to_string(), v.to_string());
        }
    }
    let n = e.orig.len();
    e.restore();
    n
}

// ---------------------------------------------------------------- proses

fn cmd0(pid: u32) -> Option<String> {
    let raw = fs::read(rp(&format!("/proc/{}/cmdline", pid))).ok()?;
    let first = raw.split(|&b| b == 0).next()?;
    Some(String::from_utf8_lossy(first).to_string())
}

/// Cari pid game (nama proses utama persis sama dengan salah satu paket).
fn find_game(pkgs: &[String], hint: u32) -> u32 {
    if hint != 0 {
        if let Some(n) = cmd0(hint) {
            if pkgs.contains(&n) {
                return hint;
            }
        }
    }
    let Ok(rd) = fs::read_dir(rp("/proc")) else { return 0 };
    for e in rd.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        if let Some(n) = cmd0(pid) {
            if pkgs.contains(&n) {
                return pid;
            }
        }
    }
    0
}

/// Game di cgroup top-app (cuma beberapa pid, jauh lebih murah dari scan seluruh /proc).
/// None = cgroup tidak tersedia (pakai scan penuh), Some(0) = tidak ada game, Some(pid) = game.
fn top_app_game(pkgs: &[String]) -> Option<u32> {
    let txt = fs::read_to_string(rp("/dev/cpuset/top-app/cgroup.procs")).ok()?;
    for pid in txt.lines().filter_map(|l| l.trim().parse::<u32>().ok()) {
        if let Some(n) = cmd0(pid) {
            if pkgs.contains(&n) {
                return Some(pid);
            }
        }
    }
    Some(0)
}

/// Nice absolut untuk semua thread game (renice biasa cuma kena thread utama).
fn nice_game(pid: u32, nice: i32) -> usize {
    let Ok(rd) = fs::read_dir(rp(&format!("/proc/{}/task", pid))) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        if let Ok(tid) = e.file_name().to_string_lossy().parse::<u32>() {
            if unsafe { setpriority(0, tid, nice) } == 0 {
                n += 1;
            }
        }
    }
    n
}

fn running_app_pkgs() -> HashSet<String> {
    let mut pkgs = HashSet::new();
    let Ok(rd) = fs::read_dir(rp("/proc")) else { return pkgs };
    for e in rd.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        // pemilik /proc/<pid> = uid proses (1 stat, tanpa baca status)
        let Ok(md) = fs::metadata(rp(&format!("/proc/{}", pid))) else { continue };
        if md.uid() < 10000 {
            continue;
        }
        if let Some(name) = cmd0(pid) {
            let pkg = name.split(':').next().unwrap_or("");
            if pkg.contains('.') {
                pkgs.insert(pkg.to_string());
            }
        }
    }
    pkgs
}

fn list_third_party_pkgs() -> HashSet<String> {
    Command::new("pm")
        .args(["list", "packages", "-3"])
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.strip_prefix("package:").map(|p| p.trim().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------- GPU stat & pre-game clean

/// (frekuensi Hz, waktu kumulatif ms) dari devfreq trans_stat.
fn gpu_times() -> Vec<(u64, u64)> {
    let mut v = Vec::new();
    let Some(t) = fs::read_to_string(rp(&format!("{}/trans_stat", GPU_DIR))).ok() else { return v };
    for l in t.lines() {
        let l = l.replace('*', "");
        let Some((a, b)) = l.split_once(':') else { continue };
        let Ok(f) = a.trim().parse::<u64>() else { continue };
        let Some(last) = b.split_whitespace().last() else { continue };
        let Ok(ms) = last.parse::<u64>() else { continue };
        v.push((f, ms));
    }
    v
}

/// "384=5% 650=10% 900=85%" dari selisih dua pembacaan.
fn gpu_delta(a: &[(u64, u64)], b: &[(u64, u64)]) -> String {
    let d: Vec<(u64, u64)> = b
        .iter()
        .map(|&(f, t)| {
            let before = a.iter().find(|x| x.0 == f).map_or(0, |x| x.1);
            (f, t.saturating_sub(before))
        })
        .collect();
    let tot: u64 = d.iter().map(|x| x.1).sum();
    if tot == 0 {
        return "tidak ada data".into();
    }
    d.iter()
        .map(|&(f, t)| format!("{}={}%", f / 1_000_000, t * 100 / tot))
        .collect::<Vec<_>>()
        .join(" ")
}

fn meminfo_line() -> String {
    let t = fs::read_to_string(rp("/proc/meminfo")).unwrap_or_default();
    let get = |k: &str| {
        t.lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            / 1024
    };
    format!("MemAvail={}MB SwapFree={}MB", get("MemAvailable:"), get("SwapFree:"))
}

fn clean_mem(kill: bool) {
    thread::sleep(Duration::from_secs(6));
    log(&format!("pre-game clean sebelum: {}", meminfo_line()));
    if kill {
        let _ = run_cmd("am", &["kill-all"]);
    }
    write_sys("/proc/sys/vm/compact_memory", "1");
    thread::sleep(Duration::from_secs(4));
    log(&format!("pre-game clean sesudah: {}", meminfo_line()));
}

// ---------------------------------------------------------------- bg trim

#[derive(Debug, PartialEq)]
enum Bg {
    Skip,
    Keep,
    Kill,
}

fn bg_verdict(pkg: &str, game_pkgs: &[String], third_party: &HashSet<String>) -> Bg {
    if game_pkgs.iter().any(|g| g == pkg) {
        return Bg::Skip;
    }
    if BG_ALLOW.iter().any(|k| pkg.contains(k)) {
        return Bg::Keep;
    }
    if BG_PROTECT.iter().any(|k| pkg.contains(k)) {
        return Bg::Skip;
    }
    if BG_KILL_SYS.contains(&pkg) || third_party.contains(pkg) {
        Bg::Kill
    } else {
        Bg::Skip
    }
}

fn appops_restore() {
    let Ok(content) = fs::read_to_string(rp(APPOPS_PATH)) else { return };
    let mut n = 0;
    for pkg in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let _ = run_cmd("cmd", &["appops", "set", pkg, "RUN_ANY_IN_BACKGROUND", "default"]);
        n += 1;
    }
    let _ = fs::write(rp(APPOPS_PATH), "");
    if n > 0 {
        log(&format!("appops dipulihkan untuk {} app", n));
    }
}

fn appops_lock(cfg: &Config, pkg: &str) {
    if !cfg.bg_appops
        || matches!(
            pkg,
            "com.google.android.gms" | "com.android.systemui" | "com.android.phone" | "com.android.settings"
        )
    {
        return;
    }
    let existing = fs::read_to_string(rp(APPOPS_PATH)).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == pkg) {
        return;
    }
    if run_cmd("cmd", &["appops", "set", pkg, "RUN_ANY_IN_BACKGROUND", "ignore"]) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(rp(APPOPS_PATH)) {
            let _ = writeln!(f, "{}", pkg);
        }
    }
}

fn bg_trim(cfg: &Config, third_party: &HashSet<String>) {
    let mut killed = Vec::new();
    let mut alive = Vec::new();
    for pkg in running_app_pkgs() {
        match bg_verdict(&pkg, &cfg.pkgs, third_party) {
            Bg::Skip => {}
            Bg::Keep => alive.push(pkg),
            Bg::Kill => {
                if !run_cmd("cmd", &["activity", "force-stop", &pkg]) {
                    let _ = run_cmd("am", &["force-stop", &pkg]);
                }
                appops_lock(cfg, &pkg);
                killed.push(pkg);
            }
        }
    }
    if !killed.is_empty() {
        log(&format!("bg_trim stop: {} | tetap: {}", killed.join(" "), alive.join(" ")));
    }
}

// ---------------------------------------------------------------- boot tweaks (permanen, ringan)

fn apply_boot_tweaks(cfg: &Config) {
    if cfg.vm_tweaks {
        write_sys("/proc/sys/vm/page-cluster", "0");
    }
    if cfg.quiet_printk {
        if let Ok(cl) = fs::read_to_string(rp("/proc/cmdline")) {
            if cl.contains("console=") {
                write_sys("/proc/sys/kernel/printk", "1 4 1 7");
            }
        }
    }
    for tf in ["/sys/kernel/debug/tracing/tracing_on", "/sys/kernel/tracing/tracing_on"] {
        write_sys(tf, "0");
    }
    write_sys("/sys/module/workqueue/parameters/power_efficient", "0");
    write_sys("/proc/sys/kernel/sched_schedstats", "0");
    write_sys("/proc/sys/kernel/printk_devkmsg", "off");
    write_sys("/proc/sys/net/ipv4/tcp_low_latency", "1");
    log("boot tweaks selesai");
}

// ---------------------------------------------------------------- game on/off

fn game_on(cfg: &Config, eng: &mut Engine) -> usize {
    // scheduler / cgroup
    eng.apply(&format!("{}/cpu.uclamp.min", CPUCTL), &cfg.uclamp_min);
    eng.apply(&format!("{}/cpu.uclamp.latency_sensitive", CPUCTL), &cfg.uclamp_lat);
    eng.apply(&format!("{}/cpu.shares", CPUCTL), &cfg.shares_top);
    if !cfg.shares_top.is_empty() {
        eng.apply(&format!("{}/cpu.shares", CPUCTL_BG), &cfg.shares_bg);
    }
    if cfg.game_cpuset {
        eng.apply(CPUSET_TOP, &cfg.game_cpus);
    }
    if cfg.eas_game_off {
        eng.apply(EAS_PATH, "0");
    }
    if cfg.cpuidle_off {
        for c in 0..8 {
            eng.apply(&format!("/sys/devices/system/cpu/cpu{}/cpuidle/state1/disable", c), "1");
        }
    }
    if cfg.encore_parity {
        for (p, v) in PARITY_LIST {
            eng.apply(p, v);
        }
    }
    if !cfg.cpu_gov_game.is_empty() {
        if let Ok(rd) = fs::read_dir(rp("/sys/devices/system/cpu/cpufreq")) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("policy") {
                    eng.apply(
                        &format!("/sys/devices/system/cpu/cpufreq/{}/scaling_governor", name),
                        &cfg.cpu_gov_game,
                    );
                }
            }
        }
    }

    // touchscreen
    if cfg.tp_game {
        eng.apply(&format!("{}/game_switch_enable", TP_DIR), "1");
    }
    if cfg.tp_nolimit {
        eng.apply(&format!("{}/oppo_tp_limit_enable", TP_DIR), "0");
    }

    // memori / bus / gpu
    if cfg.ddr_backdoor {
        eng.apply(DDR_BACKDOOR, "1");
    }
    eng.apply(DDR_FORCE, &cfg.ddr_game_min);
    // max dulu baru min, supaya min baru tidak ditolak kernel
    eng.apply(DDR_MAX, &cfg.ddr_game_max);
    eng.apply(DDR_MIN, &cfg.ddr_game_min);
    eng.apply(MTX_MIN, &cfg.mtx_game_min);
    eng.apply(DPU_MIN, &cfg.dpu_game_min);
    if !cfg.gpu_game_min.is_empty() {
        eng.apply(&format!("{}/governor", GPU_DIR), "performance");
        // max_freq bawaan bisa lebih rendah dari OPP tertinggi (mis. 650 MHz padahal OPP OC 900 ada),
        // dan min_freq di atas max_freq ditolak kernel. Naikkan max dulu (default = nilai min), baru min.
        let gmax = if cfg.gpu_game_max.is_empty() { &cfg.gpu_game_min } else { &cfg.gpu_game_max };
        eng.apply(&format!("{}/max_freq", GPU_DIR), gmax);
        eng.apply(&format!("{}/min_freq", GPU_DIR), &cfg.gpu_game_min);
    }
    eng.apply(MALI_PP, "always_on");
    eng.apply(VM_SWAP, &cfg.vm_game_swap);
    eng.apply(VM_VFS, &cfg.vm_game_vfs);

    // storage
    for q in ["sda", "sdb", "sdc"] {
        let base = format!("/sys/block/{}/queue", q);
        if !Path::new(&rp(&base)).is_dir() {
            continue;
        }
        eng.apply(&format!("{}/read_ahead_kb", base), &cfg.ufs_ra_game);
        eng.apply(&format!("{}/scheduler", base), &cfg.ufs_sched_game);
        eng.apply(&format!("{}/iostats", base), "0");
        eng.apply(&format!("{}/rq_affinity", base), "2");
    }

    eng.persist();
    eng.orig.len()
}

fn game_off(eng: &mut Engine) {
    appops_restore();
    let bad = eng.restore();
    if bad == 0 {
        log("game OFF: semua nilai asli dipulihkan");
    } else {
        log(&format!("game OFF: {} node gagal dipulihkan (coba `irqtune restore`)", bad));
    }
}

// ---------------------------------------------------------------- IRQ

fn find_irq(target: &str) -> (Option<String>, Option<String>) {
    let Ok(text) = fs::read_to_string(rp(INTERRUPTS_PATH)) else { return (None, None) };
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.last().copied() != Some(target) {
            continue;
        }
        let irq = cols.first().map(|c| c.trim_end_matches(':').to_string());
        let hw = cols
            .iter()
            .position(|&c| c == "GICv3")
            .and_then(|i| cols.get(i + 1).map(|s| s.to_string()));
        return (irq, hw);
    }
    (None, None)
}

fn setup_irq(moddir: &str, cfg: &Config) -> Option<Vec<(Option<String>, String)>> {
    if !cfg.irq_pin {
        log("IRQ_PIN=0, bagian IRQ dilewati");
        return None;
    }
    let (n_gpu, h_gpu) = find_irq("23100000.gpu");
    let (n_ufs, h_ufs) = find_irq("ufshcd");
    let (n_wif, h_wif) = find_irq("mmc2");

    let ignored: Vec<String> = [h_gpu, h_ufs, h_wif]
        .into_iter()
        .flatten()
        .filter(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if ignored.is_empty() {
        log("ERR: hwirq tidak ketemu, IRQ dilewati");
        return None;
    }

    let list = ignored.join(",");
    let conf_path = format!("{}/uniber.conf", moddir);
    let body = format!(
        "# uniber.conf - dibuat oleh IRQTune\nIGNORED_IRQ_NO = {}\nRUN_INTERVAL = 5\n",
        list
    );
    if fs::write(&conf_path, body).is_err() {
        log("ERR: gagal menulis uniber.conf");
        return None;
    }
    let _ = run_cmd("chmod", &["644", &conf_path]);
    let _ = run_cmd("chcon", &["u:object_r:vendor_configs_file:s0", &conf_path]);
    let _ = run_cmd("umount", &[UNIBER_TARGET]);
    if !run_cmd("mount", &["-o", "bind", &conf_path, UNIBER_TARGET]) {
        log("ERR: bind uniber.conf gagal");
        return None;
    }
    log(&format!("bind conf OK (IGNORED_IRQ_NO={})", list));

    let _ = run_cmd("stop", &["uniber"]);
    thread::sleep(Duration::from_secs(1));
    let _ = run_cmd("start", &["uniber"]);
    thread::sleep(Duration::from_secs(3));

    let pins = vec![
        (n_gpu, cfg.gpu_cpu.clone()),
        (n_ufs, cfg.ufs_cpu.clone()),
        (n_wif, cfg.wifi_cpu.clone()),
    ];
    for (irq, cpu) in &pins {
        if let Some(n) = irq {
            if write_sys(&format!("/proc/irq/{}/smp_affinity_list", n), cpu) {
                log(&format!("irq {} -> cpu{}", n, cpu));
            }
        }
    }

    Some(pins)
}

/// Pasang ulang affinity IRQ kalau ada yang mengembalikannya (dipanggil dari loop utama, tanpa thread).
fn repin(pins: &[(Option<String>, String)], fixn: &mut u32) {
    for (irq, want) in pins {
        let Some(n) = irq else { continue };
        let p = format!("/proc/irq/{}/smp_affinity_list", n);
        if let Some(got) = read_trim(&p) {
            if got != *want {
                write_sys(&p, want);
                *fixn += 1;
                if *fixn <= 100 {
                    log(&format!("IRQ re-pin irq {}: cpu{} -> cpu{}", n, got, want));
                }
            }
        }
    }
}

// ---------------------------------------------------------------- main loop

fn log_gpu_total(t0: &[(u64, u64)]) {
    if !t0.is_empty() {
        log(&format!("GPU total sesi (MHz=%waktu): {}", gpu_delta(t0, &gpu_times())));
    }
}

fn focused_top(pid: u32) -> bool {
    pid != 0 && read_trim(&format!("/proc/{}/cpuset", pid)).as_deref() == Some("/top-app")
}

fn nap(secs: u64) {
    for _ in 0..secs {
        if STOP.load(Ordering::SeqCst) {
            return;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

fn run_loop(pins: Option<Vec<(Option<String>, String)>>) {
    let mut eng = Engine::default();
    let mut ccache = ConfigCache::new();
    let mut repin_at = Instant::now();
    let mut repin_fix = 0u32;
    let mut game_ticks: u64 = 0;
    let mut last_pid = 0u32;
    let mut mode_on = false;
    let mut unf: i64 = 0;
    let mut bgc: i64 = 0;
    let mut tick: u64 = 0;
    let mut gpu_t0: Vec<(u64, u64)> = Vec::new();
    let mut gpu_prev: Vec<(u64, u64)> = Vec::new();
    let mut gpuc: i64 = 0;
    let mut third_party: HashSet<String> = HashSet::new();

    loop {
        if STOP.load(Ordering::SeqCst) {
            if mode_on {
                log_gpu_total(&gpu_t0);
                game_off(&mut eng);
            }
            log("daemon berhenti");
            return;
        }
        tick += 1;
        let cfg = ccache.get().clone();
        if bgc == 0 && !mode_on {
            bgc = cfg.bg_sweep;
        }

        // deteksi: cukup baca pid di top-app; game yang sudah dikenal dicek lewat 1 cmdline
        let (gpid, focused) = match top_app_game(&cfg.pkgs) {
            Some(p) if p != 0 => (p, true),
            Some(_) => {
                let alive = last_pid != 0
                    && cmd0(last_pid).map_or(false, |n| cfg.pkgs.contains(&n));
                (if alive { last_pid } else { 0 }, false)
            }
            None => {
                let g = find_game(&cfg.pkgs, last_pid);
                (g, focused_top(g))
            }
        };
        if gpid != 0 && gpid != last_pid && cfg.pre_game_clean {
            let kill = cfg.pre_game_kill;
            thread::spawn(move || clean_mem(kill));
        }
        last_pid = gpid;
        // idle: tick 5 detik (hemat), saat game: 3 detik
        let step: u64 = if mode_on { 3 } else { 5 };

        if focused {
            unf = 0;
        } else if mode_on {
            unf += step as i64;
        }
        // game mati = langsung pulih; kehilangan fokus = tunggu focus_grace
        let eff = gpid != 0 && (focused || (mode_on && unf < cfg.focus_grace));

        if focused && !mode_on {
            if cfg.bg_trim {
                third_party = list_third_party_pkgs();
            }
            let n = game_on(&cfg, &mut eng);
            let t = nice_game(gpid, cfg.game_nice);
            log(&format!(
                "game ON pid={} node={} thread_nice={}",
                gpid, n, t
            ));
            mode_on = true;
            bgc = cfg.bg_sweep;
            gpu_t0 = gpu_times();
            gpu_prev = gpu_t0.clone();
            gpuc = 0;
        } else if mode_on && !eff {
            log_gpu_total(&gpu_t0);
            game_off(&mut eng);
            mode_on = false;
            gpu_t0.clear();
            gpu_prev.clear();
        }

        if !mode_on {
            game_ticks = 0;
        }
        if mode_on {
            game_ticks += 1;
            if game_ticks % 2 == 0 {
                eng.reassert();
            }
            if tick % 5 == 0 && focused && cfg.game_nice != 0 {
                nice_game(gpid, cfg.game_nice);
            }
        }

        if mode_on && cfg.gpu_log_every > 0 && !gpu_prev.is_empty() {
            gpuc += 3;
            if gpuc >= cfg.gpu_log_every {
                gpuc = 0;
                let now = gpu_times();
                log(&format!(
                    "GPU {}s (MHz=%waktu): {} cur={}",
                    cfg.gpu_log_every,
                    gpu_delta(&gpu_prev, &now),
                    read_trim(&format!("{}/cur_freq", GPU_DIR)).unwrap_or_default()
                ));
                gpu_prev = now;
            }
        }

        if mode_on && focused && cfg.bg_trim {
            bgc += 3;
            if bgc >= cfg.bg_sweep {
                bgc = 0;
                bg_trim(&cfg, &third_party);
            }
        } else if mode_on {
            bgc = -cfg.bg_hold;
        }

        if cfg.irq_pin && repin_at.elapsed() >= Duration::from_secs(5) {
            repin_at = Instant::now();
            if let Some(p) = &pins {
                repin(p, &mut repin_fix);
            }
        }

        nap(step);
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    init_tz();

    if args.iter().any(|a| a == "restore") {
        println!("restore: {} node diproses", recover_state());
        appops_restore();
        return;
    }

    let moddir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()))
        .unwrap_or_else(|| ".".into());

    if !args.iter().any(|a| a == "now") {
        while get_prop("sys.boot_completed") != "1" {
            thread::sleep(Duration::from_secs(2));
        }
        thread::sleep(Duration::from_secs(20));
    }

    install_signals();
    let _ = fs::write(rp(LOG_PATH), "");
    let rec = recover_state();
    if rec > 0 {
        log(&format!("sisa state sesi sebelumnya dipulihkan ({} node)", rec));
    }
    let cfg = Config::load();
    apply_boot_tweaks(&cfg);
    appops_restore();
    let pins = setup_irq(&moddir, &cfg);
    log(&format!(
        "daemon aktif v6.7-rs pkgs={} cpuset={} gov={} ddr={}-{} gpu={}",
        cfg.pkgs.join(","),
        cfg.game_cpus,
        cfg.cpu_gov_game,
        cfg.ddr_game_min,
        cfg.ddr_game_max,
        cfg.gpu_game_min
    ));
    run_loop(pins);
}

// ---------------------------------------------------------------- tes (host, fake root)

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn root() -> PathBuf {
        static R: OnceLock<PathBuf> = OnceLock::new();
        R.get_or_init(|| {
            let d = env::temp_dir().join(format!("irqtune-test-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            env::set_var("IRQTUNE_ROOT", &d);
            d
        })
        .clone()
    }

    fn put(p: &str, v: &str) {
        let full = format!("{}{}", root().display(), p);
        fs::create_dir_all(Path::new(&full).parent().unwrap()).unwrap();
        fs::write(full, v).unwrap();
    }

    fn get(p: &str) -> String {
        fs::read_to_string(format!("{}{}", root().display(), p)).unwrap().trim().to_string()
    }

    #[test]
    fn config_parse() {
        let c = Config::parse("GAME_PKGS=\"a.b c.d\"\nDDR_GAME_MIN=1333 # x\nBG_TRIM=0\nGAME_NICE=-5\nCPUIDLE_OFF=true\nGPU_LOG_EVERY=30\nGPU_GAME_MIN=\"\"\nPRE_GAME_CLEAN=0\n");
        assert_eq!(c.gpu_log_every, 30);
        assert_eq!(c.gpu_game_min, "");
        assert!(!c.pre_game_clean);
        assert_eq!(c.pkgs, vec!["a.b", "c.d"]);
        assert_eq!(c.ddr_game_min, "1333");
        assert!(!c.bg_trim);
        assert!(c.cpuidle_off);
        assert_eq!(c.game_nice, -5);
        assert!(Config::default().pkgs.contains(&"com.tencent.igfit".to_string()));
    }

    #[test]
    fn snapshot_and_match() {
        root();
        put("/sys/t1/pp", "demand coarse_demand [always_on]\n");
        put("/proc/touchpanel/t_x", "x: 3\n");
        put("/sys/t1/uc", "80.00\n");
        assert_eq!(snapshot("/sys/t1/pp").unwrap(), "always_on");
        assert!(matches("/sys/t1/uc", "80"));
        assert!(!matches("/sys/t1/uc", "30"));
    }

    #[test]
    fn find_game_exact() {
        root();
        put("/proc/4242/cmdline", "com.tencent.igfit\0");
        put("/proc/4243/cmdline", "com.tencent.igfit:plugin\0");
        let pk = vec!["com.tencent.igfit".to_string()];
        assert_eq!(find_game(&pk, 0), 4242);
        assert_eq!(find_game(&pk, 4242), 4242);
        assert_eq!(find_game(&["nope.app".to_string()], 0), 0);
    }

    #[test]
    fn gpu_stat_parse() {
        root();
        let ts = "     From  :   To\n           : 384000000 650000000 900000000   time(ms)\n*  384000000:         0         3         1       100\n   650000000:         2         0         4       300\n   900000000:         0         1         0       600\nTotal transition : 11\n";
        put(&format!("{}/trans_stat", GPU_DIR), ts);
        let a = gpu_times();
        assert_eq!(a, vec![(384000000, 100), (650000000, 300), (900000000, 600)]);
        let b = vec![(384000000, 100), (650000000, 300), (900000000, 1600)];
        assert_eq!(gpu_delta(&a, &b), "384=0% 650=0% 900=100%");
        assert_eq!(gpu_delta(&a, &a), "tidak ada data");
    }

    #[test]
    fn top_app_detect() {
        root();
        put("/proc/5100/cmdline", "com.tencent.igfit\0");
        put("/proc/5101/cmdline", "com.android.systemui\0");
        put("/dev/cpuset/top-app/cgroup.procs", "5101\n5100\n");
        let pk = vec!["com.tencent.igfit".to_string()];
        assert_eq!(top_app_game(&pk), Some(5100));
        put("/dev/cpuset/top-app/cgroup.procs", "5101\n");
        assert_eq!(top_app_game(&pk), Some(0));
        fs::remove_file(rp("/dev/cpuset/top-app/cgroup.procs")).unwrap();
        assert_eq!(top_app_game(&pk), None);
    }

    #[test]
    fn config_cache_reload() {
        root();
        put("/data/local/tmp/irqtune.conf", "DDR_GAME_MIN=1333\n");
        let mut c = ConfigCache::new();
        assert_eq!(c.get().ddr_game_min, "1333");
        put("/data/local/tmp/irqtune.conf", "DDR_GAME_MIN=1024\n");
        let f = fs::File::options().write(true).open(rp(OVR_PATH)).unwrap();
        f.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
        assert_eq!(c.get().ddr_game_min, "1024");
        fs::remove_file(rp(OVR_PATH)).unwrap();
        assert_eq!(c.get().ddr_game_min, "1600");
    }

    #[test]
    fn bg_rules() {
        let g = vec!["com.tencent.igfit".to_string()];
        let tp: HashSet<String> = ["com.foo.bar".to_string(), "com.termux".to_string()].into();
        assert_eq!(bg_verdict("com.tencent.igfit", &g, &tp), Bg::Skip);
        assert_eq!(bg_verdict("com.whatsapp", &g, &tp), Bg::Keep);
        assert_eq!(bg_verdict("com.termux", &g, &tp), Bg::Skip);
        assert_eq!(bg_verdict("com.foo.bar", &g, &tp), Bg::Kill);
        assert_eq!(bg_verdict("com.google.android.apps.photos", &g, &tp), Bg::Kill);
        assert_eq!(bg_verdict("com.android.vending", &g, &tp), Bg::Kill);
        assert_eq!(bg_verdict("com.random.system", &g, &tp), Bg::Skip);
    }

    #[test]
    fn full_cycle_and_crash_recovery() {
        root();
        put("/data/local/tmp/.keep", "");
        put(&format!("{}/cpu.uclamp.min", CPUCTL), "0.00\n");
        put(&format!("{}/cpu.uclamp.latency_sensitive", CPUCTL), "0\n");
        put(&format!("{}/cpu.shares", CPUCTL), "1024\n");
        put(&format!("{}/cpu.shares", CPUCTL_BG), "512\n");
        put(CPUSET_TOP, "0-7\n");
        put(EAS_PATH, "1\n");
        put("/sys/devices/system/cpu/cpu1/cpuidle/state1/disable", "0\n");
        put("/sys/devices/system/cpu/cpufreq/policy0/scaling_governor", "schedutil\n");
        put("/sys/devices/system/cpu/cpufreq/policy6/scaling_governor", "schedutil\n");
        put(DDR_BACKDOOR, "0\n");
        put(DDR_FORCE, "0\n");
        put(DDR_MIN, "256\n");
        put(DDR_MAX, "1600\n");
        put(MTX_MIN, "76800000\n");
        put(&format!("{}/governor", GPU_DIR), "simple_ondemand\n");
        put(&format!("{}/min_freq", GPU_DIR), "384000000\n");
        put(&format!("{}/max_freq", GPU_DIR), "650000000\n");
        put(MALI_PP, "demand [coarse_demand] always_on\n");
        put(VM_SWAP, "40\n");
        put("/proc/touchpanel/game_switch_enable", "enable: 0\n");
        put("/proc/touchpanel/oppo_tp_limit_enable", "1\n");
        put("/sys/block/sda/queue/scheduler", "[mq-deadline] none\n");
        put("/sys/block/sda/queue/read_ahead_kb", "128\n");

        let mut cfg = Config::default();
        cfg.gpu_game_min = "900000000".into();
        let mut eng = Engine::default();
        let n = game_on(&cfg, &mut eng);
        assert!(n >= 15, "node tersimpan: {}", n);
        assert_eq!(get(&format!("{}/cpu.uclamp.min", CPUCTL)), "80");
        assert_eq!(get(CPUSET_TOP), "1-7");
        assert_eq!(get(EAS_PATH), "0");
        assert_eq!(get("/sys/devices/system/cpu/cpufreq/policy6/scaling_governor"), "performance");
        assert_eq!(get(DDR_MIN), "1600");
        assert_eq!(get(&format!("{}/min_freq", GPU_DIR)), "900000000");
        assert_eq!(get(&format!("{}/max_freq", GPU_DIR)), "900000000");
        assert_eq!(get("/proc/touchpanel/game_switch_enable"), "1");
        assert_eq!(get("/sys/block/sda/queue/scheduler"), "none");
        assert!(Path::new(&rp(STATE_PATH)).exists());

        // pihak lain menimpa -> reassert
        put(&format!("{}/cpu.uclamp.min", CPUCTL), "0.00\n");
        eng.reassert();
        assert_eq!(get(&format!("{}/cpu.uclamp.min", CPUCTL)), "80");

        // pulihkan
        assert_eq!(eng.restore(), 0);
        assert_eq!(get(&format!("{}/cpu.uclamp.min", CPUCTL)), "0.00");
        assert_eq!(get(CPUSET_TOP), "0-7");
        assert_eq!(get(EAS_PATH), "1");
        assert_eq!(get(DDR_FORCE), "0");
        assert_eq!(get(DDR_MIN), "256");
        assert_eq!(get(&format!("{}/governor", GPU_DIR)), "simple_ondemand");
        assert_eq!(get(&format!("{}/max_freq", GPU_DIR)), "650000000");
        assert_eq!(get(&format!("{}/min_freq", GPU_DIR)), "384000000");
        assert_eq!(get(MALI_PP), "coarse_demand");
        assert_eq!(get("/sys/block/sda/queue/scheduler"), "mq-deadline");
        assert_eq!(get("/proc/touchpanel/game_switch_enable"), "0");
        assert!(!Path::new(&rp(STATE_PATH)).exists());

        // crash: game_on lalu "daemon mati", engine baru memulihkan dari state file
        let mut eng2 = Engine::default();
        game_on(&cfg, &mut eng2);
        assert_eq!(get(VM_SWAP), "10");
        drop(eng2);
        assert!(recover_state() >= 15);
        assert_eq!(get(VM_SWAP), "40");
        assert_eq!(get(DDR_MAX), "1600");
        assert_eq!(get(CPUSET_TOP), "0-7");
        assert!(!Path::new(&rp(STATE_PATH)).exists());
    }
}
