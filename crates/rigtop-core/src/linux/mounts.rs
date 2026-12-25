//! Mount table from `/proc/mounts`.

use std::fs;

use super::SysRoots;

/// One line of the mount table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MountEntry {
    /// Source device (e.g. `/dev/nvme1n1p1`).
    pub device: String,
    /// Mount point.
    pub mount_point: String,
    /// Filesystem type.
    pub fs_type: String,
}

/// Reads `/proc/mounts`. Returns an empty list if it cannot be read.
pub fn read_mounts(roots: &SysRoots) -> Vec<MountEntry> {
    // One mount point in another encoding must not hide all the others.
    fs::read(roots.proc.join("mounts"))
        .map(|bytes| parse(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
}

/// Parses mount table text.
pub(crate) fn parse(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some(MountEntry {
                device: unescape(fields.next()?),
                mount_point: unescape(fields.next()?),
                fs_type: fields.next()?.to_owned(),
            })
        })
        .collect()
}

/// Decodes the octal escapes (`\040` for space, etc.) used in the mount table.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // An escape is a backslash followed by exactly three octal digits.
        if bytes[i] == b'\\' && i + 4 <= bytes.len() {
            let octal = std::str::from_utf8(&bytes[i + 1..i + 4]).ok();
            if let Some(value) = octal.and_then(|o| u8::from_str_radix(o, 8).ok()) {
                out.push(value);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fields_and_escapes() {
        let entries = parse(
            "/dev/nvme1n1p1 / btrfs rw,relatime 0 0\n/dev/sda1 /mnt/my\\040disk ext4 rw 0 0\n",
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].fs_type, "btrfs");
        assert_eq!(entries[1].mount_point, "/mnt/my disk");
    }

    #[test]
    fn a_mount_point_that_is_not_utf8_does_not_hide_the_others() {
        let tmp = tempfile::tempdir().unwrap();
        let roots = SysRoots {
            sys: tmp.path().join("sys"),
            proc: tmp.path().to_owned(),
        };
        let table = b"/dev/sda1 / btrfs rw 0 0\n/dev/sdb1 /mnt/caf\xe9 vfat rw 0 0\n";
        fs::write(tmp.path().join("mounts"), table).unwrap();
        let mounts = read_mounts(&roots);
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0].mount_point, "/");
    }
}
