//! Supplementary memory figures from `/proc/meminfo`, and ECC error counts
//! from EDAC.
//!
//! `sysinfo` covers total/used/available/free; this module adds the page
//! cache figure that btop-style memory panels show.

use std::fs;

use super::{SysRoots, read_u64, sorted_entries};
use crate::snapshot::EccErrors;

/// ECC errors since boot, summed over the memory controllers EDAC
/// (`/sys/devices/system/edac/mc/mc<N>/{ce,ue}_count`, readable without
/// root) knows. `None` without controllers: no ECC memory, or no EDAC
/// driver for the platform.
pub fn read_ecc(roots: &SysRoots) -> Option<EccErrors> {
    let dir = roots.sys.join("devices/system/edac/mc");
    let mut total: Option<EccErrors> = None;
    for name in sorted_entries(&dir).into_iter().filter(|n| {
        n.strip_prefix("mc")
            .is_some_and(|i| i.parse::<u32>().is_ok())
    }) {
        let mc = dir.join(name);
        let (Some(corrected), Some(uncorrected)) = (
            read_u64(&mc.join("ce_count")),
            read_u64(&mc.join("ue_count")),
        ) else {
            continue;
        };
        let sum = total.get_or_insert_default();
        sum.corrected += corrected;
        sum.uncorrected += uncorrected;
    }
    total
}

/// Returns `Cached + SReclaimable` in bytes, matching what `free` reports as
/// "buff/cache" minus buffers.
pub fn read_cached_bytes(roots: &SysRoots) -> Option<u64> {
    let text = fs::read_to_string(roots.proc.join("meminfo")).ok()?;
    parse_cached_bytes(&text)
}

/// Parses the cache figure out of `/proc/meminfo` text.
pub(crate) fn parse_cached_bytes(text: &str) -> Option<u64> {
    let mut cached = None;
    let mut reclaimable = 0;
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        // Values are in KiB: "Cached:         12345678 kB".
        let kib = || rest.split_whitespace().next()?.parse::<u64>().ok();
        match key {
            "Cached" => cached = kib(),
            "SReclaimable" => reclaimable = kib().unwrap_or(0),
            _ => {}
        }
    }
    cached.map(|c| (c + reclaimable) * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_includes_reclaimable_slab() {
        let text = "MemTotal: 100 kB\nCached:  1000 kB\nSwapCached: 5 kB\nSReclaimable: 24 kB\n";
        assert_eq!(parse_cached_bytes(text), Some(1024 * 1024));
    }

    #[test]
    fn missing_cached_line_is_none() {
        assert_eq!(parse_cached_bytes("MemTotal: 100 kB\n"), None);
    }

    #[test]
    fn sums_ecc_errors_over_controllers() {
        use crate::linux::testutil::write;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let roots = SysRoots {
            sys: root.join("sys"),
            proc: root.join("proc"),
        };
        // EDAC's directory exists without ECC memory, with no controllers.
        write(root, "sys/devices/system/edac/mc/uevent", "");
        assert_eq!(read_ecc(&roots), None);
        let mc = "sys/devices/system/edac/mc";
        write(root, &format!("{mc}/mc0/ce_count"), "3\n");
        write(root, &format!("{mc}/mc0/ue_count"), "0\n");
        write(root, &format!("{mc}/mc1/ce_count"), "2\n");
        write(root, &format!("{mc}/mc1/ue_count"), "1\n");
        assert_eq!(
            read_ecc(&roots),
            Some(EccErrors {
                corrected: 5,
                uncorrected: 1
            })
        );
    }
}
