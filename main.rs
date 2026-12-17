use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const LOG_PATH: &str = "/data/local/tmp/irqtune.log";
const OVR_PATH: &str = "/data/local/tmp/irqtune.conf";
const APPOPS_PATH: &str = "/data/local/tmp/irqtune.appops";
const UNIBER_TARGET: &str = "/vendor/etc/uniber.conf";
const INTERRUPTS_PATH: &str = "/proc/interrupts";

const CPUCTL: &str = "/dev/cpuctl/top-app";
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

const GAME_PKGS: &[&str] = &[
    "com.pubg.krmobile",
    "com.tencent.ig",
    "com.pubg.imobile",
    "com.vng.pubgmobile",
    "com.rekoo.pubgm",
];

const BG_ALLOW: &[&str] = &["whatsapp", "instagram", "telegram", "nekogram", "kotatogram"];
const BG_PROTECT: &[&str] = &[
    "termux",
    "kernelsu",
    "ksu",
    "magisk",
    "apatch",
    "lsposed",
    "zygisk",
    "hma",
    "encore",
    "gamelog",
    "irqtune",
    "webui",
    "inputmethod",
    "keyboard",
    "launcher",
];
const BG_KILL_SYS: &[&str] = &[
    "com.google.android.googlequicksearchbox",
    "com.android.vending",
    "com.android.chrome",
    "com.android.apps.photos",
    "com.android.apps.maps",
    "com.google.android.youtube",
    "com.google.android.apps.youtube.music",
    "com.google.android.apps.messaging",
];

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

const SF_HWUI_PROPS: &[(&str, &str)] = &[
    ("debug.sf.disable_backpressure", "1"),
    ("debug.sf.predict_hwc_composition_strategy", "1"),
    ("debug.sf.max_frame_latency", "2"),
    ("debug.sf.disable_hwc_vds", "1"),
    ("debug.sf.luma_sampling", "0"),
    ("debug.sf.enable_transaction_tracing", "false"),
    ("debug.sf.enable_layer_caching", "false"),
    ("debug.choreographer.low_latency", "1"),
    ("debug.choreographer.zero_jitter", "1"),
    ("debug.hwui.skia_tracing_enabled", "false"),
    ("debug.hwui.skia_use_perfetto_track_events", "false"),
    ("debug.hwui.skip_eglmanager_telemetry", "true"),
    ("debug.hwui.profile", "false"),
    ("debug.hwui.overdraw", "false"),
    ("debug.hwui.show_dirty_regions", "false"),
    ("debug.hwui.skip_empty_damage", "true"),
    ("debug.hwui.use_buffer_age", "true"),
    ("debug.hwui.use_partial_updates", "true"),
];

#[derive(Clone)]
struct Config {
    gpu_cpu: String,
    ufs_cpu: String,
    wifi_cpu: String,
    irq_pin: bool,
    uclamp_min: String,
    uclamp_lat: String,
    game_cpuset: bool,
    game_cpus: String,
    normal_cpus: String,
    vm_tweaks: bool,
    pre_game_clean: bool,
    pre_game_kill: bool,
    sys_renice: bool,
    ui_trace_off: bool,
    quiet_printk: bool,
    ddr_game_min: String,
    ddr_game_max: String,
    ddr_backdoor: bool,
    mtx_game_min: String,
    dpu_game_min: String,
    gpu_game_min: String,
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
    bg_trim: bool,
    bg_appops: bool,
    bg_sweep: u64,
    bg_hold: i64,
    focus_grace: u64,
    tp_game: bool,
    tp_nolimit: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gpu_cpu: "6".into(),
            ufs_cpu: "3".into(),
            wifi_cpu: "2".into(),
            irq_pin: true,
            uclamp_min: "80".into(),
            uclamp_lat: "1".into(),
            game_cpuset: true,
            game_cpus: "1-7".into(),
            normal_cpus: "0-7".into(),
            vm_tweaks: true,
            pre_game_clean: true,
            pre_game_kill: false,
            sys_renice: false,
            ui_trace_off: false,
            quiet_printk: true,
            ddr_game_min: "1600".into(),
            ddr_game_max: "1600".into(),
            ddr_backdoor: true,
            mtx_game_min: "512000000".into(),
            dpu_game_min: "384000000".into(),
            gpu_game_min: "650000000".into(),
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
        let mut cfg = Self::default();
        if let Ok(content) = fs::read_to_string(OVR_PATH) {
            for raw in content.lines() {
                let line = raw.split('#').next().unwrap_or("").trim();
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                let key = k.trim();
                let val = v.trim().trim_matches('"').trim_matches('\'');
                match key {
                    "GPU_CPU" => cfg.gpu_cpu = val.into(),
                    "UFS_CPU" => cfg.ufs_cpu = val.into(),
                    "WIFI_CPU" => cfg.wifi_cpu = val.into(),
                    "IRQ_PIN" => cfg.irq_pin = val == "1",
                    "UCLAMP_MIN" => cfg.uclamp_min = val.into(),
                    "UCLAMP_LAT" => cfg.uclamp_lat = val.into(),
                    "GAME_CPUSET" => cfg.game_cpuset = val == "1",
                    "GAME_CPUS" => cfg.game_cpus = val.into(),
                    "NORMAL_CPUS" => cfg.normal_cpus = val.into(),
                    "VM_TWEAKS" => cfg.vm_tweaks = val == "1",
                    "PRE_GAME_CLEAN" => cfg.pre_game_clean = val == "1",
                    "PRE_GAME_KILL" => cfg.pre_game_kill = val == "1",
                    "SYS_RENICE" => cfg.sys_renice = val == "1",
                    "UI_TRACE_OFF" => cfg.ui_trace_off = val == "1",
                    "QUIET_PRINTK" => cfg.quiet_printk = val == "1",
                    "DDR_GAME_MIN" => cfg.ddr_game_min = val.into(),
                    "DDR_GAME_MAX" => cfg.ddr_game_max = val.into(),
                    "DDR_BACKDOOR" => cfg.ddr_backdoor = val == "1",
                    "MTX_GAME_MIN" => cfg.mtx_game_min = val.into(),
                    "DPU_GAME_MIN" => cfg.dpu_game_min = val.into(),
                    "GPU_GAME_MIN" => cfg.gpu_game_min = val.into(),
                    "EAS_GAME_OFF" => cfg.eas_game_off = val == "1",
                    "ENCORE_PARITY" => cfg.encore_parity = val == "1",
                    "CPU_GOV_GAME" => cfg.cpu_gov_game = val.into(),
                    "CPUIDLE_OFF" => cfg.cpuidle_off = val == "1",
                    "UFS_SCHED_GAME" => cfg.ufs_sched_game = val.into(),
                    "UFS_RA_GAME" => cfg.ufs_ra_game = val.into(),
                    "VM_GAME_SWAP" => cfg.vm_game_swap = val.into(),
                    "VM_GAME_VFS" => cfg.vm_game_vfs = val.into(),
                    "SHARES_TOP" => cfg.shares_top = val.into(),
                    "SHARES_BG" => cfg.shares_bg = val.into(),
                    "BG_TRIM" => cfg.bg_trim = val == "1",
                    "BG_APPOPS" => cfg.bg_appops = val == "1",
                    "BG_SWEEP" => {
                        if let Ok(n) = val.parse() {
                            cfg.bg_sweep = n;
                        }
                    }
                    "BG_HOLD" => {
                        if let Ok(n) = val.parse() {
                            cfg.bg_hold = n;
                        }
                    }
                    "FOCUS_GRACE" => {
                        if let Ok(n) = val.parse() {
                            cfg.focus_grace = n;
                        }
                    }
                    "TP_GAME" => cfg.tp_game = val == "1",
                    "TP_NOLIMIT" => cfg.tp_nolimit = val == "1",
                    _ => {}
                }
            }
        }
        cfg
    }
}

#[derive(Default)]
struct SavedState {
    values: BTreeMap<String, String>,
    active_brackets: BTreeMap<String, String>,
}

impl SavedState {
    fn save_and_write(&mut self, path: &str, new_val: &str) -> bool {
        if !Path::new(path).exists() {
            return false;
        }
        if !self.values.contains_key(path) {
            if let Some(cur) = read_trim(path) {
                self.values.insert(path.to_string(), cur);
            }
        }
        write_sys(path, new_val)
    }

    fn save_bracket_and_write(&mut self, path: &str, new_val: &str) -> bool {
        if !Path::new(path).exists() {
            return false;
        }
        if !self.active_brackets.contains_key(path) {
            if let Some(cur) = read_active_bracket(path) {
                self.active_brackets.insert(path.to_string(), cur);
            }
        }
        write_sys(path, new_val)
    }

    fn restore_all(&mut self) {
        // Restore DDR force before min/max so governor accepts original bounds cleanly.
        if let Some(v) = self.values.remove(DDR_FORCE) {
            write_sys(DDR_FORCE, &v);
        }
        if let Some(v) = self.values.remove(DDR_BACKDOOR) {
            write_sys(DDR_BACKDOOR, &v);
        }
        for (k, v) in std::mem::take(&mut self.values) {
            write_sys(&k, &v);
        }
        for (k, v) in std::mem::take(&mut self.active_brackets) {
            write_sys(&k, &v);
        }
    }
}

fn log_msg(logger: &Arc<Mutex<()>>, msg: &str) {
    let _guard = logger.lock().unwrap_or_else(|e| e.into_inner());
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() % 86400)
        .unwrap_or(0);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(LOG_PATH) {
        let _ = writeln!(f, "{:02}:{:02}:{:02} {}", h, m, s, msg);
    }
}

fn read_trim(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn write_sys(path: &str, value: &str) -> bool {
    if !Path::new(path).exists() {
        return false;
    }
    fs::write(path, value).is_ok()
}

fn read_active_bracket(path: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    for tok in text.split_whitespace() {
        if let Some(inner) = tok.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            return Some(inner.to_string());
        }
    }
    None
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

fn set_prop(name: &str, value: &str) {
    let _ = run_cmd("setprop", &[name, value]);
}

fn pids_of(name: &str) -> Vec<u32> {
    let out = Command::new("pidof").arg(name).output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .split_whitespace()
            .filter_map(|p| p.parse::<u32>().ok())
            .collect(),
        _ => Vec::new(),
    }
}

fn renice(pid: u32, prio: i32) {
    let _ = run_cmd("renice", &["-n", &prio.to_string(), "-p", &pid.to_string()]);
}

fn meminfo_summary() -> String {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut mem_avail = 0u64;
    let mut swap_free = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemAvailable:") {
            mem_avail = rest.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0) / 1024;
        } else if let Some(rest) = line.strip_prefix("SwapFree:") {
            swap_free = rest.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0) / 1024;
        }
    }
    format!("MemAvail={}MB SwapFree={}MB", mem_avail, swap_free)
}

fn apply_boot_tweaks(cfg: &Config, log: &Arc<Mutex<()>>) {
    if Path::new(CPUCTL).is_dir() {
        write_sys(&format!("{}/cpu.uclamp.min", CPUCTL), &cfg.uclamp_min);
        write_sys(&format!("{}/cpu.uclamp.latency_sensitive", CPUCTL), &cfg.uclamp_lat);
        log_msg(
            log,
            &format!(
                "uclamp top-app min={} lat={}",
                read_trim(&format!("{}/cpu.uclamp.min", CPUCTL)).unwrap_or_default(),
                read_trim(&format!("{}/cpu.uclamp.latency_sensitive", CPUCTL)).unwrap_or_default()
            ),
        );
    }

    if cfg.vm_tweaks {
        write_sys("/proc/sys/vm/page-cluster", "0");
    }
    if cfg.quiet_printk {
        if let Ok(cmdline) = fs::read_to_string("/proc/cmdline") {
            if cmdline.contains("console=") {
                write_sys("/proc/sys/kernel/printk", "1 4 1 7");
            }
        }
    }

    for tf in [
        "/sys/kernel/debug/tracing/tracing_on",
        "/sys/kernel/tracing/tracing_on",
    ] {
        write_sys(tf, "0");
    }
    write_sys("/sys/kernel/rcu_normal", "0");
    write_sys("/sys/kernel/rcu_expedited", "1");
    write_sys("/sys/module/workqueue/parameters/power_efficient", "0");
    write_sys("/proc/sys/kernel/sched_schedstats", "0");
    write_sys("/proc/sys/kernel/printk_devkmsg", "off");

    write_sys("/proc/sys/net/core/netdev_max_backlog", "8192");
    write_sys("/proc/sys/net/core/somaxconn", "2048");
    write_sys("/proc/sys/net/ipv4/tcp_tw_reuse", "1");
    write_sys("/proc/sys/net/ipv4/tcp_fin_timeout", "15");
    write_sys("/proc/sys/net/ipv4/tcp_low_latency", "1");

    for proc_name in ["surfaceflinger", "inputflinger"] {
        for pid in pids_of(proc_name) {
            renice(pid, -18);
            let _ = run_cmd("ionice", &["-c", "1", "-n", "0", "-p", &pid.to_string()]);
        }
    }

    for (k, v) in SF_HWUI_PROPS {
        set_prop(k, v);
    }

    if cfg.ui_trace_off {
        let _ = run_cmd("cmd", &["window", "tracing", "stop"]);
        let _ = run_cmd("cmd", &["input_method", "tracing", "stop"]);
        let _ = run_cmd("cmd", &["accessibility", "stop-trace"]);
    }

    log_msg(
        log,
        &format!(
            "v6.4-rs boot: rcu_exp={} pe={} schedstats={}",
            read_trim("/sys/kernel/rcu_expedited").unwrap_or_default(),
            read_trim("/sys/module/workqueue/parameters/power_efficient").unwrap_or_default(),
            read_trim("/proc/sys/kernel/sched_schedstats").unwrap_or_default()
        ),
    );
}

fn appops_restore(log: &Arc<Mutex<()>>) {
    let Ok(content) = fs::read_to_string(APPOPS_PATH) else {
        return;
    };
    let mut n = 0usize;
    for line in content.lines() {
        let pkg = line.trim();
        if pkg.is_empty() {
            continue;
        }
        let _ = run_cmd("cmd", &["appops", "set", pkg, "RUN_ANY_IN_BACKGROUND", "default"]);
        n += 1;
    }
    let _ = fs::write(APPOPS_PATH, "");
    if n > 0 {
        log_msg(log, &format!("appops dipulihkan untuk {} app", n));
    }
}

fn appops_lock(cfg: &Config, pkg: &str) {
    if !cfg.bg_appops {
        return;
    }
    if matches!(
        pkg,
        "com.google.android.gms"
            | "com.android.systemui"
            | "com.android.phone"
            | "com.android.settings"
    ) {
        return;
    }
    let existing = fs::read_to_string(APPOPS_PATH).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == pkg) {
        return;
    }
    if run_cmd("cmd", &["appops", "set", pkg, "RUN_ANY_IN_BACKGROUND", "ignore"]) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(APPOPS_PATH) {
            let _ = writeln!(f, "{}", pkg);
        }
    }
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

fn running_app_pkgs() -> HashSet<String> {
    let mut pkgs = HashSet::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pkgs;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid_str = name.to_string_lossy();
        if !pid_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let status_path = entry.path().join("status");
        let Ok(status) = fs::read_to_string(&status_path) else {
            continue;
        };
        let uid = status
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|u| u.parse::<u32>().ok())
            .unwrap_or(0);
        if uid < 10000 {
            continue;
        }
        if let Ok(cmd) = fs::read_to_string(entry.path().join("cmdline")) {
            let proc_name = cmd.split('\0').next().unwrap_or("");
            let pkg = proc_name.split(':').next().unwrap_or("");
            if !pkg.is_empty() && pkg.contains('.') {
                pkgs.insert(pkg.to_string());
            }
        }
    }
    pkgs
}

fn bg_trim(cfg: &Config, third_party: &HashSet<String>, log: &Arc<Mutex<()>>) {
    let mut killed = Vec::new();
    let mut alive = Vec::new();
    for pkg in running_app_pkgs() {
        if GAME_PKGS.contains(&pkg.as_str()) {
            continue;
        }
        if BG_ALLOW.iter().any(|k| pkg.contains(k)) {
            alive.push(pkg);
            continue;
        }
        if BG_PROTECT.iter().any(|k| pkg.contains(k)) {
            continue;
        }
        if BG_KILL_SYS.contains(&pkg.as_str()) || third_party.contains(&pkg) {
            if !run_cmd("cmd", &["activity", "force-stop", &pkg]) {
                let _ = run_cmd("am", &["force-stop", &pkg]);
            }
            appops_lock(cfg, &pkg);
            killed.push(pkg);
        }
    }
    log_msg(
        log,
        &format!(
            "bg_trim: stop:{} | tetap:{} | {}",
            if killed.is_empty() { "-".into() } else { killed.join(" ") },
            if alive.is_empty() { "-".into() } else { alive.join(" ") },
            meminfo_summary()
        ),
    );
}

fn tp_last_token(path: &str) -> Option<String> {
    read_trim(path).and_then(|s| s.split_whitespace().last().map(|t| t.to_string()))
}

fn tp_assert(cfg: &Config, log: &Arc<Mutex<()>>) {
    let gs = format!("{}/game_switch_enable", TP_DIR);
    if cfg.tp_game && Path::new(&gs).exists() && tp_last_token(&gs).as_deref() != Some("1") {
        if write_sys(&gs, "1") {
            log_msg(log, "touch: game_switch_enable -> 1");
        }
    }
    let lim = format!("{}/oppo_tp_limit_enable", TP_DIR);
    if cfg.tp_nolimit && Path::new(&lim).exists() && tp_last_token(&lim).as_deref() != Some("0") {
        if write_sys(&lim, "0") {
            log_msg(log, "touch: oppo_tp_limit_enable -> 0");
        }
    }
}

fn tp_restore(cfg: &Config, log: &Arc<Mutex<()>>) {
    if cfg.tp_game {
        write_sys(&format!("{}/game_switch_enable", TP_DIR), "0");
    }
    if cfg.tp_nolimit {
        write_sys(&format!("{}/oppo_tp_limit_enable", TP_DIR), "1");
    }
    log_msg(log, "touch: dikembalikan");
}

fn game_on(cfg: &Config, gpid: u32, saved: &mut SavedState, log: &Arc<Mutex<()>>) {
    if !cfg.shares_top.is_empty() {
        saved.save_and_write("/dev/cpuctl/top-app/cpu.shares", &cfg.shares_top);
        if !cfg.shares_bg.is_empty() {
            saved.save_and_write("/dev/cpuctl/background/cpu.shares", &cfg.shares_bg);
        }
    }
    if cfg.eas_game_off {
        saved.save_and_write(EAS_PATH, "0");
    }
    if cfg.cpuidle_off {
        for c in 0..8 {
            saved.save_and_write(
                &format!("/sys/devices/system/cpu/cpu{}/cpuidle/state1/disable", c),
                "1",
            );
        }
    }
    if cfg.encore_parity {
        for (p, v) in PARITY_LIST {
            saved.save_and_write(p, v);
        }
    }
    if !cfg.cpu_gov_game.is_empty() {
        if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu/cpufreq") {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("policy") {
                    let gov = e.path().join("scaling_governor");
                    if let Some(p) = gov.to_str() {
                        saved.save_and_write(p, &cfg.cpu_gov_game);
                    }
                }
            }
        }
    }
    if cfg.ddr_backdoor {
        saved.save_and_write(DDR_BACKDOOR, "1");
    }
    renice(gpid, -10);
    if cfg.sys_renice {
        for sp in pids_of("system_server") {
            renice(sp, -10);
        }
        for sp in pids_of("com.android.systemui") {
            renice(sp, -5);
        }
    }
    if !cfg.ddr_game_min.is_empty() {
        saved.save_and_write(DDR_FORCE, &cfg.ddr_game_min);
        saved.save_and_write(DDR_MIN, &cfg.ddr_game_min);
    }
    if !cfg.ddr_game_max.is_empty() {
        saved.save_and_write(DDR_MAX, &cfg.ddr_game_max);
    }
    if !cfg.mtx_game_min.is_empty() {
        saved.save_and_write(MTX_MIN, &cfg.mtx_game_min);
    }
    if !cfg.dpu_game_min.is_empty() {
        saved.save_and_write(DPU_MIN, &cfg.dpu_game_min);
    }
    if !cfg.gpu_game_min.is_empty() {
        saved.save_and_write(&format!("{}/governor", GPU_DIR), "performance");
        saved.save_and_write(&format!("{}/min_freq", GPU_DIR), &cfg.gpu_game_min);
    }
    saved.save_bracket_and_write(MALI_PP, "always_on");
    if !cfg.vm_game_swap.is_empty() {
        saved.save_and_write(VM_SWAP, &cfg.vm_game_swap);
    }
    if !cfg.vm_game_vfs.is_empty() {
        saved.save_and_write(VM_VFS, &cfg.vm_game_vfs);
    }
    if !cfg.ufs_ra_game.is_empty() || !cfg.ufs_sched_game.is_empty() {
        for q in ["sda", "sdb", "sdc"] {
            let base = format!("/sys/block/{}/queue", q);
            if !Path::new(&base).is_dir() {
                continue;
            }
            if !cfg.ufs_ra_game.is_empty() {
                saved.save_and_write(&format!("{}/read_ahead_kb", base), &cfg.ufs_ra_game);
            }
            if !cfg.ufs_sched_game.is_empty() {
                saved.save_bracket_and_write(&format!("{}/scheduler", base), &cfg.ufs_sched_game);
            }
            saved.save_and_write(&format!("{}/iostats", base), "0");
            saved.save_and_write(&format!("{}/rq_affinity", base), "2");
        }
    }
    log_msg(log, &format!("game ON (pid={})", gpid));
}

fn game_off(cfg: &Config, saved: &mut SavedState, log: &Arc<Mutex<()>>) {
    if cfg.sys_renice {
        for sp in pids_of("system_server") {
            renice(sp, 0);
        }
        for sp in pids_of("com.android.systemui") {
            renice(sp, 0);
        }
    }
    tp_restore(cfg, log);
    appops_restore(log);
    saved.restore_all();
    log_msg(log, "game OFF: selesai dipulihkan");
}

fn find_irq(target: &str) -> (Option<String>, Option<String>) {
    let Ok(text) = fs::read_to_string(INTERRUPTS_PATH) else {
        return (None, None);
    };
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.last().copied() != Some(target) {
            continue;
        }
        let irq = cols.first().map(|c| c.trim_end_matches(':').to_string());
        let hw = cols
            .iter()
            .position(|&c| c == "GICv3")
            .and_then(|idx| cols.get(idx + 1).map(|s| s.to_string()));
        return (irq, hw);
    }
    (None, None)
}

fn setup_irq(moddir: &str, cfg: &Config, log: &Arc<Mutex<()>>) {
    if !cfg.irq_pin {
        log_msg(log, "IRQ_PIN=0, bagian IRQ dilewati");
        return;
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
        log_msg(log, "ERR: hwirq tidak ketemu, IRQ dilewati");
        return;
    }

    let list = ignored.join(",");
    let conf_path = format!("{}/uniber.conf", moddir);
    let conf_body = format!(
        "# uniber.conf - dibuat oleh IRQTune\nIGNORED_IRQ_NO = {}\nRUN_INTERVAL = 5\n",
        list
    );
    if fs::write(&conf_path, conf_body).is_err() {
        log_msg(log, "ERR: gagal menulis uniber.conf");
        return;
    }
    let _ = run_cmd("chmod", &["644", &conf_path]);
    let _ = run_cmd("chcon", &["u:object_r:vendor_configs_file:s0", &conf_path]);
    let _ = run_cmd("umount", &[UNIBER_TARGET]);
    if !run_cmd("mount", &["-o", "bind", &conf_path, UNIBER_TARGET]) {
        log_msg(log, "ERR: bind uniber.conf gagal");
        return;
    }
    log_msg(log, &format!("bind conf OK (IGNORED_IRQ_NO={})", list));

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
            let p = format!("/proc/irq/{}/smp_affinity_list", n);
            if write_sys(&p, cpu) {
                log_msg(log, &format!("irq {} -> cpu{}", n, cpu));
            }
        }
    }

    let log_repin = Arc::clone(log);
    thread::spawn(move || {
        let mut fixn = 0u32;
        loop {
            thread::sleep(Duration::from_secs(5));
            let cur_cfg = Config::load();
            if !cur_cfg.irq_pin {
                break;
            }
            for (irq, want) in &pins {
                let Some(n) = irq else { continue };
                let p = format!("/proc/irq/{}/smp_affinity_list", n);
                if let Some(got) = read_trim(&p) {
                    if got != *want {
                        write_sys(&p, want);
                        fixn += 1;
                        if fixn <= 200 {
                            log_msg(
                                &log_repin,
                                &format!("IRQ RE-PIN irq {}: cpu{} -> cpu{}", n, got, want),
                            );
                        }
                    }
                }
            }
        }
    });
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let now_mode = args.iter().any(|a| a == "now");
    let moddir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()))
        .unwrap_or_else(|| ".".into());

    if !now_mode {
        while get_prop("sys.boot_completed") != "1" {
            thread::sleep(Duration::from_secs(2));
        }
        thread::sleep(Duration::from_secs(20));
    }

    let _ = fs::write(LOG_PATH, "");
    let log = Arc::new(Mutex::new(()));
    let boot_cfg = Config::load();

    apply_boot_tweaks(&boot_cfg, &log);
    appops_restore(&log);
    setup_irq(&moddir, &boot_cfg, &log);

    log_msg(
        &log,
        &format!(
            "game daemon aktif (cpuset={} game={} gov={} ddr={}-{} gpu={})",
            boot_cfg.game_cpuset,
            boot_cfg.game_cpus,
            boot_cfg.cpu_gov_game,
            boot_cfg.ddr_game_min,
            boot_cfg.ddr_game_max,
            boot_cfg.gpu_game_min
        ),
    );

    let mut last_pid = 0u32;
    let mut mode_on = false;
    let mut unf: u64 = 0;
    let mut bgc: i64 = 0;
    let mut third_party: HashSet<String> = HashSet::new();
    let mut saved = SavedState::default();

    loop {
        let cfg = Config::load();
        let mut gpid = 0u32;
        for pkg in GAME_PKGS {
            if let Some(&p) = pids_of(pkg).first() {
                gpid = p;
                break;
            }
        }

        if gpid == 0 {
            last_pid = 0;
        } else if gpid != last_pid {
            last_pid = gpid;
            if cfg.pre_game_clean {
                let kill = cfg.pre_game_kill;
                let log_c = Arc::clone(&log);
                thread::spawn(move || {
                    thread::sleep(Duration::from_secs(6));
                    log_msg(&log_c, &format!("pre-game clean sebelum: {}", meminfo_summary()));
                    if kill {
                        let _ = run_cmd("am", &["kill-all"]);
                    }
                    write_sys("/proc/sys/vm/compact_memory", "1");
                    thread::sleep(Duration::from_secs(4));
                    log_msg(&log_c, &format!("pre-game clean sesudah: {}", meminfo_summary()));
                });
            }
        }

        let focused = gpid != 0
            && read_trim(&format!("/proc/{}/cpuset", gpid)).as_deref() == Some("/top-app");
        if focused {
            unf = 0;
        } else if mode_on {
            unf += 3;
        }
        let eff = focused || (mode_on && unf < cfg.focus_grace);

        if cfg.game_cpuset {
            let want = if eff { &cfg.game_cpus } else { &cfg.normal_cpus };
            if read_trim(CPUSET_TOP).as_deref() != Some(want.as_str()) {
                if write_sys(CPUSET_TOP, want) {
                    log_msg(&log, &format!("top-app cpus -> {}", want));
                }
            }
        }

        if !cfg.uclamp_min.is_empty() {
            let p = format!("{}/cpu.uclamp.min", CPUCTL);
            let cur = read_trim(&p).unwrap_or_default();
            if cur != cfg.uclamp_min && cur != format!("{}.00", cfg.uclamp_min) {
                write_sys(&p, &cfg.uclamp_min);
            }
        }
        if !cfg.uclamp_lat.is_empty() {
            let p = format!("{}/cpu.uclamp.latency_sensitive", CPUCTL);
            if read_trim(&p).as_deref() != Some(cfg.uclamp_lat.as_str()) {
                write_sys(&p, &cfg.uclamp_lat);
            }
        }

        if eff {
            tp_assert(&cfg, &log);
        }

        if cfg.bg_trim && focused {
            bgc += 3;
            if bgc >= cfg.bg_sweep as i64 {
                bgc = 0;
                if third_party.is_empty() {
                    third_party = list_third_party_pkgs();
                }
                bg_trim(&cfg, &third_party, &log);
            }
        } else if mode_on {
            bgc = -cfg.bg_hold;
        } else {
            bgc = cfg.bg_sweep as i64;
        }

        if focused && !mode_on {
            third_party = list_third_party_pkgs();
            game_on(&cfg, gpid, &mut saved, &log);
            mode_on = true;
        } else if !eff && mode_on {
            game_off(&cfg, &mut saved, &log);
            mode_on = false;
        }

        thread::sleep(Duration::from_secs(3));
    }
}
