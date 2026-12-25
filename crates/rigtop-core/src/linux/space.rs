//! Capacity of the mounted filesystems, from the mount table and
//! `statvfs`.
//!
//! `statvfs` does not return while the filesystem does not answer (sshfs
//! after the connection broke, for example), so each mount is asked on a
//! thread of its own: one that hangs keeps its last numbers, and the others
//! go on. (`sysinfo`, used on other platforms, asks one after the other.)

use std::collections::HashMap;
use std::ffi::CString;
use std::mem::MaybeUninit;
use std::time::{Duration, Instant};

use super::lookup::{LOOKUP_WAIT, Lookup};
use super::mounts::MountEntry;
use crate::snapshot::FilesystemUsage;
use crate::system::{Volume, is_pseudo_filesystem, merge_volumes};

/// Filesystem types left out besides the pseudo filesystems: without a
/// capacity that matters, or (network shares) known to hang.
const SKIPPED: &[&str] = &[
    "rootfs",
    "cgroup",
    "pstore",
    "rpc_pipefs",
    "iso9660",
    "devpts",
    "hugetlbfs",
    "mqueue",
    "cifs",
    "nfs",
    "nfs4",
    "autofs",
];

/// Total and available bytes.
type Space = (u64, u64);

/// What is known of one mount.
#[derive(Debug, Default)]
struct Known {
    last: Option<Space>,
    lookup: Lookup<Option<Space>>,
}

/// Reads capacities, remembering those of mounts that do not answer.
#[derive(Debug)]
pub struct SpaceReader {
    known: HashMap<MountEntry, Known>,
    /// Asks a mount point (replaced in tests).
    ask: fn(&str) -> Option<Space>,
    /// How long one reading waits for all mounts together.
    wait: Duration,
}

impl Default for SpaceReader {
    fn default() -> Self {
        Self {
            known: HashMap::new(),
            ask: statvfs,
            wait: LOOKUP_WAIT,
        }
    }
}

impl SpaceReader {
    /// Creates a reader that knows nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The filesystems among `mounts`, merged by source device.
    pub fn read(&mut self, mounts: &[MountEntry]) -> Vec<FilesystemUsage> {
        let mut shown: Vec<&MountEntry> = Vec::new();
        for mount in mounts {
            if is_shown(mount) && !shown.contains(&mount) {
                shown.push(mount);
            }
        }
        self.known.retain(|mount, _| shown.contains(&mount));
        let deadline = Instant::now() + self.wait;
        let ask = self.ask;
        merge_volumes(shown.into_iter().filter_map(|mount| {
            let known = self.known.entry(mount.clone()).or_default();
            let mount_point = mount.mount_point.clone();
            let wait = deadline.saturating_duration_since(Instant::now());
            // The last numbers also stay when the mount answers with an error.
            if let Some(Some(space)) = known.lookup.run(wait, move || ask(&mount_point)) {
                known.last = Some(space);
            }
            let (total_bytes, available_bytes) = known.last?;
            Some(Volume {
                device: mount.device.clone(),
                fs_type: mount.fs_type.clone(),
                mount_point: mount.mount_point.clone(),
                total_bytes,
                available_bytes,
            })
        }))
    }
}

/// Whether the capacity of `mount` is of interest.
fn is_shown(mount: &MountEntry) -> bool {
    let below = |dir: &str| mount.mount_point.starts_with(dir);
    !(is_pseudo_filesystem(&mount.fs_type)
        || SKIPPED.contains(&mount.fs_type.as_str())
        || below("/sys")
        || below("/proc")
        || (below("/run") && !below("/run/media"))
        || mount.device.starts_with("sunrpc"))
}

/// Total and available bytes of the filesystem at `mount_point`; `None` if
/// it has no capacity or cannot be asked.
fn statvfs(mount_point: &str) -> Option<Space> {
    let path = CString::new(mount_point).ok()?;
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated string and `stat` has room for the
    // structure, which is only read after the call filled it in.
    let stat = unsafe {
        while libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return None;
            }
        }
        stat.assume_init()
    };
    // These are 32 bits wide on some platforms.
    #[allow(clippy::unnecessary_cast)]
    let bytes = |blocks| (stat.f_frsize as u64).saturating_mul(blocks as u64);
    Some((bytes(stat.f_blocks), bytes(stat.f_bavail))).filter(|&(total, _)| total > 0)
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    fn mount(device: &str, mount_point: &str, fs_type: &str) -> MountEntry {
        MountEntry {
            device: device.to_owned(),
            mount_point: mount_point.to_owned(),
            fs_type: fs_type.to_owned(),
        }
    }

    /// The first mount point and the available bytes of each filesystem.
    fn available(filesystems: &[FilesystemUsage]) -> Vec<(&str, u64)> {
        filesystems
            .iter()
            .map(|fs| (fs.mount_points[0].as_str(), fs.available_bytes))
            .collect()
    }

    #[test]
    fn a_hanging_mount_does_not_hold_up_the_others() {
        let mounts = [
            mount("host:/", "/mnt/remote", "fuse.sshfs"),
            mount("/dev/sda1", "/", "ext4"),
        ];
        let start = Instant::now();
        let mut reader = SpaceReader {
            ask: |_| Some((100, 50)),
            ..Default::default()
        };
        let both = [("/", 50), ("/mnt/remote", 50)];
        assert_eq!(available(&reader.read(&mounts)), both);

        // The connection breaks: the last numbers stay, the others go on.
        reader.ask = |mount_point| {
            if mount_point == "/mnt/remote" {
                thread::sleep(Duration::from_secs(1));
            }
            Some((100, 40))
        };
        reader.wait = Duration::from_millis(50);
        // The first of these may give "/" no time any more; it is there in
        // the next.
        reader.read(&mounts);
        thread::sleep(Duration::from_millis(50));
        let stuck = [("/", 40), ("/mnt/remote", 50)];
        assert_eq!(available(&reader.read(&mounts)), stuck);
        assert_eq!(available(&reader.read(&mounts)), stuck);
        assert!(start.elapsed() < Duration::from_millis(800), "held up");

        // It answers after all, and is forgotten once unmounted.
        thread::sleep(Duration::from_millis(1200));
        let again = [("/", 40), ("/mnt/remote", 40)];
        assert_eq!(available(&reader.read(&mounts)), again);
        assert_eq!(available(&reader.read(&mounts[1..])), [("/", 40)]);
        assert_eq!(reader.known.len(), 1);
    }

    #[test]
    fn lists_what_has_a_capacity_once() {
        let mounts = [
            mount("proc", "/proc", "proc"),
            mount("/dev/sda1", "/", "btrfs"),
            mount("/dev/sda1", "/home", "btrfs"),
            mount("/dev/sda1", "/home", "btrfs"),
            mount("nas:/export", "/mnt/nas", "nfs4"),
            mount("tmpfs", "/tmp", "tmpfs"),
            mount("/dev/sdb1", "/run/media/me/usb", "vfat"),
            mount("tracefs", "/run/trace", "tracefs"),
            mount("broken", "/mnt/broken", "fuse"),
        ];
        let mut reader = SpaceReader {
            ask: |mount_point| (mount_point != "/mnt/broken").then_some((100, 50)),
            ..Default::default()
        };
        let filesystems = reader.read(&mounts);
        let mount_points: Vec<_> = filesystems.iter().map(|fs| &fs.mount_points).collect();
        assert_eq!(
            mount_points,
            [&vec!["/", "/home"], &vec!["/run/media/me/usb"]]
        );
    }

    #[test]
    fn asks_a_real_filesystem() {
        let (total, available) = statvfs(env!("CARGO_MANIFEST_DIR")).unwrap();
        assert!(total >= available);
        assert_eq!(statvfs("/nonexistent"), None);
        assert_eq!(statvfs("/proc"), None, "no capacity");
    }
}
