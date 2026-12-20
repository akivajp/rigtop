//! NVIDIA GPU statistics via NVML.
//!
//! `nvml-wrapper` loads `libnvidia-ml` at runtime, so machines without an
//! NVIDIA driver simply report no GPUs instead of failing to start.

use std::collections::HashMap;

use nvml_wrapper::Nvml;
use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::enum_wrappers::device::{Clock, EccCounter, MemoryError, TemperatureSensor};
use nvml_wrapper::enums::device::{SampleValue, UsedGpuMemory};
use nvml_wrapper::structs::device::FieldId;
use nvml_wrapper::sys_exports::field_id::NVML_FI_DEV_MEMORY_TEMP;
use nvml_wrapper::{Device, struct_wrappers::device::ProcessInfo as NvmlProcessInfo};

use crate::snapshot::{EccErrors, GpuProcess, GpuStats, PcieLink};

/// Collects per-GPU and per-process statistics from NVML.
pub struct NvmlCollector {
    /// `None` when the library or driver is unavailable.
    nvml: Option<Nvml>,
    /// Why NVML could not be initialized, for diagnostics.
    init_error: Option<String>,
    /// Newest per-process utilization sample timestamp seen, per GPU index.
    /// Passing it back to NVML returns only samples newer than the last poll.
    last_sample_ts: HashMap<u32, u64>,
    /// Whether to query per-process utilization, the costliest NVML call
    /// (about 2 ms per GPU). Only the full process table shows it.
    process_utilization: bool,
    /// Whether ECC is on, per GPU index (changing it takes a reboot).
    ecc_enabled: HashMap<u32, bool>,
    /// Whether NVML reports the memory temperature, per GPU index (data
    /// center cards do, GeForce cards do not).
    nvml_memory_temp: HashMap<u32, bool>,
    /// Memory and hotspot temperatures from NvAPI (`None` when turned off
    /// or unavailable).
    #[cfg(target_os = "linux")]
    nvapi: Option<crate::linux::nvapi::NvapiThermals>,
    /// PCI bus number per GPU index, to find the GPU in NvAPI (`None` when
    /// two GPUs share the number in different PCI domains).
    #[cfg(target_os = "linux")]
    pci_buses: HashMap<u32, Option<u32>>,
}

impl NvmlCollector {
    /// Initializes NVML. Never fails; check [`NvmlCollector::init_error`] for the reason
    /// when no GPUs are reported. NvAPI is used for memory and hotspot
    /// temperatures where available (see [`NvmlCollector::with_nvapi`]).
    pub fn new() -> Self {
        Self::with_nvapi(true)
    }

    /// Like [`NvmlCollector::new`], with NvAPI (the undocumented source of
    /// GeForce memory and hotspot temperatures, Linux only) on or off.
    pub fn with_nvapi(nvapi: bool) -> Self {
        let (nvml, init_error) = Self::init();
        // NvAPI is part of the same driver; without NVML there is no
        // NVIDIA GPU to match its readings to.
        #[cfg(target_os = "linux")]
        let nvapi = (nvapi && nvml.is_some())
            .then(|| crate::linux::nvapi::NvapiThermals::open().ok())
            .flatten();
        #[cfg(not(target_os = "linux"))]
        let _ = nvapi;
        Self {
            nvml,
            init_error,
            last_sample_ts: HashMap::new(),
            process_utilization: true,
            ecc_enabled: HashMap::new(),
            nvml_memory_temp: HashMap::new(),
            #[cfg(target_os = "linux")]
            nvapi,
            #[cfg(target_os = "linux")]
            pci_buses: HashMap::new(),
        }
    }

    /// NVIDIA ships no NVML for macOS (nvml-wrapper would look for `nvml.dll`
    /// there), so it is not tried, and having no GPUs is not worth a note.
    #[cfg(target_os = "macos")]
    fn init() -> (Option<Nvml>, Option<String>) {
        (None, None)
    }

    #[cfg(not(target_os = "macos"))]
    fn init() -> (Option<Nvml>, Option<String>) {
        match Nvml::init() {
            Ok(nvml) => (Some(nvml), None),
            Err(err) => (None, Some(err.to_string())),
        }
    }

    /// Turns the per-process utilization query on or off (off while only
    /// the top processes are wanted, as for an overview).
    pub fn set_process_utilization(&mut self, enabled: bool) {
        self.process_utilization = enabled;
    }

    /// The NVML initialization error, if any.
    pub fn init_error(&self) -> Option<&str> {
        self.init_error.as_deref()
    }

    /// Queries every NVIDIA GPU. Individual metrics a device does not support
    /// are left as `None`.
    pub fn collect(&mut self) -> Vec<GpuStats> {
        let Some(nvml) = self.nvml.as_ref() else {
            return Vec::new();
        };
        let count = nvml.device_count().unwrap_or(0);
        #[cfg(target_os = "linux")]
        if self.nvapi.is_some() && self.pci_buses.len() != count as usize {
            self.pci_buses = pci_buses(nvml, count);
        }
        let mut gpus = Vec::with_capacity(count as usize);
        for index in 0..count {
            let Ok(device) = nvml.device_by_index(index) else {
                continue;
            };
            let last_ts = self.last_sample_ts.get(&index).copied();
            let ecc = *self.ecc_enabled.entry(index).or_insert_with(|| {
                device
                    .is_ecc_enabled()
                    .is_ok_and(|mode| mode.currently_enabled)
            });
            let (mut stats, newest_ts) =
                collect_device(index, &device, last_ts, self.process_utilization);
            if ecc {
                stats.ecc = ecc_errors(&device);
            }
            let nvml_memory_temp = self.nvml_memory_temp.entry(index).or_insert(true);
            if *nvml_memory_temp {
                stats.memory_temperature_c = memory_temperature(&device);
                // Asked once more only after a restart: unsupported stays
                // unsupported.
                *nvml_memory_temp = stats.memory_temperature_c.is_some();
            }
            #[cfg(target_os = "linux")]
            if let Some(nvapi) = &self.nvapi
                && let Some(bus) = self.pci_buses.get(&index).copied().flatten()
                && let Some(reading) = nvapi.read(bus)
            {
                stats.memory_temperature_c = stats.memory_temperature_c.or(reading.memory_c);
                stats.hotspot_temperature_c = reading.hotspot_c;
            }
            if let Some(ts) = newest_ts {
                self.last_sample_ts.insert(index, ts);
            }
            gpus.push(stats);
        }
        gpus
    }
}

impl Default for NvmlCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads one device. Also returns the newest process sample timestamp.
fn collect_device(
    index: u32,
    device: &Device<'_>,
    last_ts: Option<u64>,
    process_utilization: bool,
) -> (GpuStats, Option<u64>) {
    let utilization = device.utilization_rates().ok();
    let memory = device.memory_info().ok();
    let (processes, newest_ts) = collect_processes(device, last_ts, process_utilization);
    let stats = GpuStats {
        index,
        vendor: "NVIDIA".to_owned(),
        name: device.name().unwrap_or_else(|_| format!("GPU {index}")),
        // NVML covers discrete NVIDIA GPUs only.
        integrated: false,
        utilization_percent: utilization.as_ref().map(|u| u.gpu as f32),
        memory_utilization_percent: utilization.as_ref().map(|u| u.memory as f32),
        memory_used_bytes: memory.as_ref().map(|m| m.used),
        memory_total_bytes: memory.as_ref().map(|m| m.total),
        temperature_c: device
            .temperature(TemperatureSensor::Gpu)
            .ok()
            .map(|t| t as f32),
        // Filled in by the caller (NVML field values or NvAPI).
        memory_temperature_c: None,
        hotspot_temperature_c: None,
        // NVML reports milliwatts.
        power_w: device.power_usage().ok().map(|mw| mw as f32 / 1000.0),
        power_limit_w: device
            .enforced_power_limit()
            .ok()
            .map(|mw| mw as f32 / 1000.0),
        fan_percent: device.fan_speed(0).ok().map(|p| p as f32),
        clock_mhz: device.clock_info(Clock::Graphics).ok(),
        throttle_reasons: device
            .current_throttle_reasons()
            .map(throttle_reasons)
            .unwrap_or_default(),
        ecc: None,
        pcie: pcie_link(device),
        processes,
    };
    (stats, newest_ts)
}

/// The reasons worth showing: idling, application or display clock
/// settings and sync boost are not held-down clocks.
fn throttle_reasons(reasons: ThrottleReasons) -> Vec<String> {
    let mut names = Vec::new();
    if reasons.contains(ThrottleReasons::SW_POWER_CAP) {
        names.push("power cap");
    }
    if reasons.contains(ThrottleReasons::SW_THERMAL_SLOWDOWN) {
        names.push("thermal");
    }
    if reasons.contains(ThrottleReasons::HW_THERMAL_SLOWDOWN) {
        names.push("hw thermal");
    }
    if reasons.contains(ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN) {
        names.push("power brake");
    }
    // Set together with the two above; alone, its cause is not known.
    if reasons.contains(ThrottleReasons::HW_SLOWDOWN)
        && !reasons.intersects(
            ThrottleReasons::HW_THERMAL_SLOWDOWN | ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN,
        )
    {
        names.push("hw slowdown");
    }
    names.into_iter().map(str::to_owned).collect()
}

/// The memory temperature NVML reports (data-center cards; GeForce cards
/// answer "not supported" or zero).
fn memory_temperature(device: &Device<'_>) -> Option<f32> {
    let samples = device
        .field_values_for(&[FieldId(NVML_FI_DEV_MEMORY_TEMP)])
        .ok()?;
    let celsius = match samples.into_iter().next()?.ok()?.value.ok()? {
        SampleValue::F64(v) => v as f32,
        SampleValue::U32(v) => v as f32,
        SampleValue::U64(v) => v as f32,
        SampleValue::I64(v) => v as f32,
    };
    (celsius > 0.0 && celsius < 255.0).then_some(celsius)
}

/// PCI bus number per GPU index. A number shared by two GPUs (in different
/// PCI domains) maps to `None`: NvAPI tells them apart by bus number only.
#[cfg(target_os = "linux")]
fn pci_buses(nvml: &Nvml, count: u32) -> HashMap<u32, Option<u32>> {
    let buses: Vec<(u32, Option<u32>)> = (0..count)
        .map(|index| {
            let bus = nvml
                .device_by_index(index)
                .and_then(|d| d.pci_info())
                .ok()
                .map(|pci| pci.bus);
            (index, bus)
        })
        .collect();
    buses
        .iter()
        .map(|&(index, bus)| {
            let shared = buses
                .iter()
                .filter(|(_, b)| b.is_some() && *b == bus)
                .count()
                > 1;
            (index, bus.filter(|_| !shared))
        })
        .collect()
}

/// ECC errors since the driver loaded.
fn ecc_errors(device: &Device<'_>) -> Option<EccErrors> {
    let count = |kind| device.total_ecc_errors(kind, EccCounter::Volatile).ok();
    Some(EccErrors {
        corrected: count(MemoryError::Corrected)?,
        uncorrected: count(MemoryError::Uncorrected)?,
    })
}

fn pcie_link(device: &Device<'_>) -> Option<PcieLink> {
    Some(PcieLink {
        generation: device.current_pcie_link_gen().ok()?,
        width: device.current_pcie_link_width().ok()?,
        max_generation: device.max_pcie_link_gen().ok()?,
        max_width: device.max_pcie_link_width().ok()?,
    })
}

/// Merges compute and graphics process lists with per-process utilization
/// (when `with_utilization`).
fn collect_processes(
    device: &Device<'_>,
    last_ts: Option<u64>,
    with_utilization: bool,
) -> (Vec<GpuProcess>, Option<u64>) {
    // A process can appear in both lists (e.g. CUDA + OpenGL); keep one entry
    // per pid with the larger memory figure.
    let mut by_pid: HashMap<u32, GpuProcess> = HashMap::new();
    let lists = [
        device.running_compute_processes(),
        device.running_graphics_processes(),
    ];
    for info in lists.into_iter().flat_map(|r| r.unwrap_or_default()) {
        let memory = used_memory(&info);
        let entry = by_pid.entry(info.pid).or_insert_with(|| GpuProcess {
            pid: info.pid,
            ..Default::default()
        });
        entry.memory_bytes = entry.memory_bytes.max(memory);
    }

    // Utilization samples: keep the newest sample of each pid. Skipped when
    // not wanted or when no process uses the GPU (often a second GPU).
    let mut newest_ts = last_ts;
    if !with_utilization || by_pid.is_empty() {
        let mut processes: Vec<GpuProcess> = by_pid.into_values().collect();
        processes.sort_unstable_by_key(|p| std::cmp::Reverse(p.memory_bytes));
        return (processes, newest_ts);
    }
    // NotFound means "no samples since last_ts", which is normal for idle
    // GPUs; NotSupported is common on older devices. Both just mean no data.
    let samples = device
        .process_utilization_stats(last_ts)
        .unwrap_or_default();
    let mut latest: HashMap<u32, (u64, u32)> = HashMap::new();
    for sample in samples {
        newest_ts = Some(newest_ts.map_or(sample.timestamp, |t| t.max(sample.timestamp)));
        let slot = latest.entry(sample.pid).or_insert((0, 0));
        if sample.timestamp >= slot.0 {
            // The busiest engine: 3D/compute (SM), or the video encoder or
            // decoder of a transcoding job, as for AMD and Intel GPUs.
            let busiest = sample.sm_util.max(sample.enc_util).max(sample.dec_util);
            *slot = (sample.timestamp, busiest);
        }
    }
    for (pid, (_, busiest)) in latest {
        if let Some(process) = by_pid.get_mut(&pid) {
            process.sm_percent = Some(busiest as f32);
        }
    }

    let mut processes: Vec<GpuProcess> = by_pid.into_values().collect();
    processes.sort_unstable_by_key(|p| std::cmp::Reverse(p.memory_bytes));
    (processes, newest_ts)
}

fn used_memory(info: &NvmlProcessInfo) -> Option<u64> {
    match info.used_gpu_memory {
        UsedGpuMemory::Used(bytes) => Some(bytes),
        UsedGpuMemory::Unavailable => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_reasons_worth_showing() {
        assert!(throttle_reasons(ThrottleReasons::GPU_IDLE).is_empty());
        assert!(throttle_reasons(ThrottleReasons::NONE).is_empty());
        assert_eq!(
            throttle_reasons(ThrottleReasons::SW_POWER_CAP | ThrottleReasons::GPU_IDLE),
            ["power cap"]
        );
        assert_eq!(
            throttle_reasons(ThrottleReasons::HW_SLOWDOWN | ThrottleReasons::HW_THERMAL_SLOWDOWN),
            ["hw thermal"]
        );
        assert_eq!(
            throttle_reasons(ThrottleReasons::HW_SLOWDOWN),
            ["hw slowdown"]
        );
    }
}
