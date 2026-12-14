//! CPU / GPU / memory sampling from /proc, so a run reports its own cost and
//! the compositor's without extra tools (intel_gpu_top is not installed; i915
//! exposes per-client GPU time in fdinfo).

use std::collections::HashMap;
use std::fs;

pub fn clk_tck() -> f64 {
    100.0 // Linux USER_HZ; sysconf is not worth a libc dependency here
}

/// utime + stime in clock ticks.
pub fn cpu_ticks(pid: u32) -> Option<u64> {
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &s[s.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // fields after "(comm) ": state=0, ..., utime=11, stime=12
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

/// Sum of drm-engine-* busy time (ns) over all engines (render, copy, video, ...)
/// of the process's DRM clients, deduplicated by (drm-pdev, drm-client-id):
/// dup'd fds share a client, and client ids are per device. None when the
/// process has no DRM client exposing engine counters (unavailable, not zero).
pub fn gpu_ns(pid: u32) -> Option<u64> {
    let mut clients: HashMap<(String, String), u64> = HashMap::new();
    let rd = fs::read_dir(format!("/proc/{pid}/fdinfo")).ok()?;
    for e in rd.flatten() {
        let Ok(s) = fs::read_to_string(e.path()) else {
            continue;
        };
        let mut id = None;
        let mut pdev = String::new();
        let mut ns = 0u64;
        let mut has_engine = false;
        for l in s.lines() {
            if let Some(v) = l.strip_prefix("drm-client-id:") {
                id = Some(v.trim().to_string());
            } else if let Some(v) = l.strip_prefix("drm-pdev:") {
                pdev = v.trim().to_string();
            } else if let Some(v) = l.strip_prefix("drm-engine-") {
                has_engine = true;
                if let Some((_, val)) = v.split_once(':') {
                    if let Some(n) = val.trim().strip_suffix(" ns") {
                        ns += n.parse::<u64>().unwrap_or(0);
                    }
                }
            }
        }
        if let (Some(id), true) = (id, has_engine) {
            clients.insert((pdev, id), ns);
        }
    }
    if clients.is_empty() {
        None
    } else {
        Some(clients.values().sum())
    }
}

pub fn fmt_gpu(v: Option<f64>) -> String {
    v.map(|g| format!("{g:.1}%"))
        .unwrap_or_else(|| "n/a".into())
}

/// (VmRSS, VmHWM) in KiB for this process.
pub fn rss_kib() -> (u64, u64) {
    let s = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let get = |k: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|v| v.split_whitespace().next()?.parse().ok())
            .unwrap_or(0)
    };
    (get("VmRSS:"), get("VmHWM:"))
}

pub fn pidof(name: &str) -> Option<u32> {
    for e in fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|c| c.trim() == name)
            .unwrap_or(false)
        {
            return Some(pid);
        }
    }
    None
}

#[derive(Clone, Copy)]
pub struct Sample {
    pub t: std::time::Instant,
    pub self_cpu: u64,
    pub self_gpu: Option<u64>,
    pub comp_cpu: u64,
    pub comp_gpu: Option<u64>,
}

pub fn sample(comp: Option<u32>) -> Sample {
    let me = std::process::id();
    Sample {
        t: std::time::Instant::now(),
        self_cpu: cpu_ticks(me).unwrap_or(0),
        self_gpu: gpu_ns(me),
        comp_cpu: comp.and_then(cpu_ticks).unwrap_or(0),
        comp_gpu: comp.and_then(gpu_ns),
    }
}

/// Percent of one core (all threads) / of summed GPU engine time between two samples.
pub fn delta(a: &Sample, b: &Sample) -> (f64, Option<f64>, f64, Option<f64>) {
    let dt = b.t.duration_since(a.t).as_secs_f64().max(1e-6);
    let cpu = |x: u64, y: u64| (y.saturating_sub(x)) as f64 / clk_tck() / dt * 100.0;
    let gpu =
        |x: Option<u64>, y: Option<u64>| Some((y?.saturating_sub(x?)) as f64 / 1e9 / dt * 100.0);
    (
        cpu(a.self_cpu, b.self_cpu),
        gpu(a.self_gpu, b.self_gpu),
        cpu(a.comp_cpu, b.comp_cpu),
        gpu(a.comp_gpu, b.comp_gpu),
    )
}
