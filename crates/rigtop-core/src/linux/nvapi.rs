//! Memory (VRAM junction) and hotspot temperatures of NVIDIA GPUs from
//! NvAPI, for cards where NVML has no memory temperature (GeForce cards:
//! GDDR6X and GDDR7 run hottest in the memory).
//!
//! The driver's user-mode `libnvidia-api.so.1` exposes functions only
//! through `nvapi_QueryInterface` and numeric IDs. The thermal sensor
//! queries used here are not documented by NVIDIA; the IDs and structure
//! layouts are the ones used by other open-source monitors (LACT, for one).
//! Only read-only queries are made, without root.
//!
//! Checked on an RTX 4090 (GDDR6X) and an RTX 4000 Ada (GDDR6) with driver
//! 595: both report a memory and a hotspot channel.

use std::collections::HashMap;
use std::ffi::{c_int, c_void};

/// NvAPI's limit on thermal channels per GPU.
const CHANNELS: usize = 32;
/// Positions in [`ChannelInfo::primary`]: which channel plays which role.
const ROLE_CORE: usize = 0;
const ROLE_HOTSPOT: usize = 1;
const ROLE_MEMORY: usize = 3;

// Interface IDs for `nvapi_QueryInterface` (hashes of the function names).
const NVAPI_INITIALIZE: u32 = 0x0150_E828;
const NVAPI_UNLOAD: u32 = 0xD22B_DD7E;
const NVAPI_ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const NVAPI_GPU_GET_BUS_ID: u32 = 0x1BE0_B8E5;
const NVAPI_GPU_THERMAL_SENSORS_INFO: u32 = 0x0BC8_163D;
const NVAPI_GPU_THERMAL_SENSORS_STATUS: u32 = 0x65FE_3AAD;

/// What the driver knows about a GPU's thermal channels (version 2).
#[repr(C)]
struct ChannelInfo {
    version: u32,
    /// Bit `n`: channel `n` exists.
    mask: u32,
    reserved: [u8; 32],
    /// Per-channel descriptions (84 bytes each), not needed here.
    descriptors: [u8; 84 * CHANNELS],
    /// The channel playing each role (255: none).
    primary: [u8; 5],
}

/// Current channel readings (version 2), in 1/256 °C.
#[repr(C)]
struct ChannelStatus {
    version: u32,
    /// Channels to read on input; channels read on output.
    mask: u32,
    reserved: [u8; 32],
    values: [i32; CHANNELS],
}

/// NvAPI structure versions carry the structure size.
const fn struct_version<T>() -> u32 {
    (2 << 16) | std::mem::size_of::<T>() as u32
}

type QueryInterface = unsafe extern "C" fn(u32) -> *mut c_void;
type NoArgs = unsafe extern "C" fn() -> c_int;
type EnumGpus = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> c_int;
type GetBusId = unsafe extern "C" fn(*mut c_void, *mut u32) -> c_int;
type GetInfo = unsafe extern "C" fn(*mut c_void, *mut ChannelInfo) -> c_int;
type GetStatus = unsafe extern "C" fn(*mut c_void, *mut ChannelStatus) -> c_int;

/// One GPU's channels worth reading.
struct Gpu {
    /// NvAPI's opaque handle (kept as an address so that the reader is
    /// `Send`; the handle is valid until NvAPI is unloaded).
    handle: usize,
    mask: u32,
    memory: Option<usize>,
    hotspot: Option<usize>,
}

/// Memory and hotspot temperature of one GPU (°C).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reading {
    pub memory_c: Option<f32>,
    pub hotspot_c: Option<f32>,
}

/// Reads NvAPI thermal channels, by PCI bus number.
pub struct NvapiThermals {
    library: usize,
    unload: NoArgs,
    status: GetStatus,
    /// GPUs by PCI bus number. NvAPI gives only the 8-bit bus number, so a
    /// bus number seen on two GPUs (different PCI domains) is left out
    /// rather than risk reporting one card's temperature for another.
    gpus: HashMap<u32, Gpu>,
}

impl NvapiThermals {
    /// Loads NvAPI and finds the GPUs with a memory or hotspot channel.
    /// Fails without the library (no NVIDIA driver, or an old one) or
    /// when no GPU has such a channel.
    pub fn open() -> Result<Self, String> {
        // SAFETY: dlopen/dlsym with NUL-terminated names; the symbol is
        // NvAPI's documented entry point with this signature.
        let library =
            unsafe { libc::dlopen(c"libnvidia-api.so.1".as_ptr(), libc::RTLD_NOW) } as usize;
        if library == 0 {
            return Err("libnvidia-api.so.1 not found".to_owned());
        }
        let result = unsafe { Self::load(library) };
        if result.is_err() {
            // SAFETY: the handle came from dlopen above and nothing from it
            // is kept.
            unsafe { libc::dlclose(library as *mut c_void) };
        }
        result
    }

    /// # Safety
    /// `library` must be a handle from `dlopen` of `libnvidia-api.so.1`.
    unsafe fn load(library: usize) -> Result<Self, String> {
        let query =
            unsafe { libc::dlsym(library as *mut c_void, c"nvapi_QueryInterface".as_ptr()) };
        if query.is_null() {
            return Err("nvapi_QueryInterface not found".to_owned());
        }
        // SAFETY: the symbol has this signature.
        let query: QueryInterface = unsafe { std::mem::transmute(query) };
        let resolve = |id: u32| {
            // SAFETY: a plain lookup by ID.
            let address = unsafe { query(id) };
            if address.is_null() {
                Err(format!("NvAPI function {id:#010x} not available"))
            } else {
                Ok(address)
            }
        };
        // SAFETY (all transmutes): each ID names a function with the
        // signature given to it, as in NvAPI's headers and other users.
        let initialize: NoArgs = unsafe { std::mem::transmute(resolve(NVAPI_INITIALIZE)?) };
        let unload: NoArgs = unsafe { std::mem::transmute(resolve(NVAPI_UNLOAD)?) };
        let enum_gpus: EnumGpus =
            unsafe { std::mem::transmute(resolve(NVAPI_ENUM_PHYSICAL_GPUS)?) };
        let bus_id: GetBusId = unsafe { std::mem::transmute(resolve(NVAPI_GPU_GET_BUS_ID)?) };
        let info: GetInfo =
            unsafe { std::mem::transmute(resolve(NVAPI_GPU_THERMAL_SENSORS_INFO)?) };
        let status: GetStatus =
            unsafe { std::mem::transmute(resolve(NVAPI_GPU_THERMAL_SENSORS_STATUS)?) };

        // SAFETY: no arguments.
        if unsafe { initialize() } != 0 {
            return Err("NvAPI initialization failed".to_owned());
        }
        let mut thermals = Self {
            library,
            unload,
            status,
            gpus: HashMap::new(),
        };
        // NvAPI's limit on physical GPUs.
        let mut handles = [std::ptr::null_mut::<c_void>(); 64];
        let mut count = 0u32;
        // SAFETY: the array has room for NvAPI's maximum of 64 handles.
        if unsafe { enum_gpus(handles.as_mut_ptr(), &mut count) } != 0 {
            // Dropping `thermals` unloads NvAPI.
            return Err("NvAPI found no GPUs".to_owned());
        }
        let mut ambiguous = Vec::new();
        for &handle in handles.iter().take(count as usize) {
            let mut bus = 0u32;
            // SAFETY: a handle from the enumeration and a valid out pointer.
            if unsafe { bus_id(handle, &mut bus) } != 0 {
                continue;
            }
            if thermals.gpus.contains_key(&bus) || ambiguous.contains(&bus) {
                thermals.gpus.remove(&bus);
                ambiguous.push(bus);
                continue;
            }
            // SAFETY: plain data; zero is a valid value for every field.
            let mut channel_info: ChannelInfo = unsafe { std::mem::zeroed() };
            channel_info.version = struct_version::<ChannelInfo>();
            channel_info.primary = [u8::MAX; 5];
            // SAFETY: a handle from the enumeration and a sized structure.
            if unsafe { info(handle, &mut channel_info) } != 0 {
                continue;
            }
            let memory = primary_channel(&channel_info, ROLE_MEMORY);
            let hotspot = primary_channel(&channel_info, ROLE_HOTSPOT);
            if memory.is_some() || hotspot.is_some() {
                thermals.gpus.insert(
                    bus,
                    Gpu {
                        handle: handle as usize,
                        // Only the channels read (fewer channels, faster
                        // reads).
                        mask: [memory, hotspot]
                            .into_iter()
                            .flatten()
                            .fold(0, |mask, channel| mask | 1 << channel),
                        memory,
                        hotspot,
                    },
                );
            }
        }
        if thermals.gpus.is_empty() {
            return Err("no GPU with memory or hotspot sensors".to_owned());
        }
        Ok(thermals)
    }

    /// The current readings of the GPU on PCI bus `bus`, if it has any.
    pub fn read(&self, bus: u32) -> Option<Reading> {
        let gpu = self.gpus.get(&bus)?;
        // SAFETY: plain data; zero is a valid value for every field.
        let mut status: ChannelStatus = unsafe { std::mem::zeroed() };
        status.version = struct_version::<ChannelStatus>();
        status.mask = gpu.mask;
        // SAFETY: a handle from the enumeration (NvAPI is still loaded)
        // and a sized structure.
        if unsafe { (self.status)(gpu.handle as *mut c_void, &mut status) } != 0 {
            return None;
        }
        let value = |channel: Option<usize>| {
            let channel = channel?;
            if status.mask & (1 << channel) == 0 {
                return None;
            }
            celsius(status.values[channel])
        };
        Some(Reading {
            memory_c: value(gpu.memory),
            hotspot_c: value(gpu.hotspot),
        })
    }
}

impl Drop for NvapiThermals {
    fn drop(&mut self) {
        // SAFETY: NvAPI was initialized by `load`, and no handle is used
        // after this.
        unsafe {
            (self.unload)();
            libc::dlclose(self.library as *mut c_void);
        }
    }
}

/// The channel playing `role`, if it exists and is not the core sensor
/// (a card without the role may point it at the core channel).
fn primary_channel(info: &ChannelInfo, role: usize) -> Option<usize> {
    let channel = info.primary[role] as usize;
    (channel < CHANNELS
        && info.mask & (1 << channel) != 0
        && channel != info.primary[ROLE_CORE] as usize)
        .then_some(channel)
}

/// A reading in 1/256 °C, unless it is outside what a sensor can report
/// (255 °C is the driver's "no reading").
fn celsius(raw: i32) -> Option<f32> {
    let c = raw as f32 / 256.0;
    (c > 0.0 && c < 255.0).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_match_the_driver() {
        // The sizes the driver expects (they are part of the version).
        assert_eq!(std::mem::size_of::<ChannelInfo>(), 2736);
        assert_eq!(std::mem::size_of::<ChannelStatus>(), 168);
    }

    #[test]
    fn picks_channels_by_role() {
        // SAFETY: plain data.
        let mut info: ChannelInfo = unsafe { std::mem::zeroed() };
        info.mask = 0xff;
        // As on an RTX 4090: core 0, hotspot 1, memory 7.
        info.primary = [0, 1, 255, 7, 255];
        assert_eq!(primary_channel(&info, ROLE_HOTSPOT), Some(1));
        assert_eq!(primary_channel(&info, ROLE_MEMORY), Some(7));
        // No such role, a missing channel, the core channel itself.
        assert_eq!(primary_channel(&info, 2), None);
        info.mask = 0x7f;
        assert_eq!(primary_channel(&info, ROLE_MEMORY), None);
        info.primary[ROLE_HOTSPOT] = 0;
        assert_eq!(primary_channel(&info, ROLE_HOTSPOT), None);
    }

    #[test]
    fn readings_in_fixed_point() {
        assert_eq!(celsius(72 * 256), Some(72.0));
        assert_eq!(celsius(23_360), Some(91.25));
        assert_eq!(celsius(255 * 256), None);
        assert_eq!(celsius(0), None);
    }

    /// Reads the real driver (`cargo test -- --ignored nvapi`).
    #[test]
    #[ignore]
    fn nvapi_reads_the_installed_driver() {
        let thermals = NvapiThermals::open().expect("NvAPI");
        for bus in thermals.gpus.keys() {
            eprintln!("bus {bus}: {:?}", thermals.read(*bus));
            let start = std::time::Instant::now();
            for _ in 0..100 {
                thermals.read(*bus);
            }
            eprintln!("  {:?} per read", start.elapsed() / 100);
        }
    }
}
