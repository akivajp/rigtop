//! Which process listens on which port: the sockets of `/proc/net/tcp`,
//! `tcp6`, `udp` and `udp6`, matched by inode with the descriptors in
//! `/proc/<pid>/fd` (links to `socket:[<inode>]`).
//!
//! ```text
//!   sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
//!    0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 48213 1 ...
//! ```
//!
//! For TCP these are the sockets in the LISTEN state. UDP has no such
//! state; the sockets that are bound but not connected to a peer take
//! packets from anyone, and are the ones listed (as `ss -lu` does). That
//! includes clients waiting for answers.
//!
//! What cannot be known is kept apart from "does not listen": the
//! descriptors of other users' processes are readable only by root, and the
//! tables hold only the sockets of rigtop's own network namespace, so a
//! process in another one (most containers) is unknown too.
//!
//! Following every descriptor of every process takes a readlink each, so
//! the tables are read every [`REFRESH_EVERY`], and the descriptors only of
//! processes that are new, or of all when a socket turned up whose owner is
//! not known yet (and every [`RESCAN_EVERY`], as descriptors can be handed
//! from one process to another).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use super::SysRoots;
use crate::snapshot::{ListeningPort, ProcessInfo};

/// How often the socket tables are read.
const REFRESH_EVERY: Duration = Duration::from_secs(5);

/// How often the descriptors of all processes are listed even without a new
/// socket.
const RESCAN_EVERY: Duration = Duration::from_secs(60);

/// `st` of a listening TCP socket (`TCP_LISTEN`).
const TCP_LISTEN: u8 = 0x0a;
/// `st` of a UDP socket without a peer (`TCP_CLOSE`).
const UDP_UNCONNECTED: u8 = 0x07;

/// Parses a table of `/proc/net`, adding its listening sockets by inode.
/// Lines that make no sense are left out.
fn parse_table(text: &str, protocol: &str, sockets: &mut HashMap<u64, ListeningPort>) {
    let wanted = if protocol == "tcp" {
        TCP_LISTEN
    } else {
        UDP_UNCONNECTED
    };
    // The first line is the header.
    for line in text.lines().skip(1) {
        if let Some((inode, address, port)) = parse_line(line, wanted) {
            sockets.insert(
                inode,
                ListeningPort {
                    protocol: protocol.to_owned(),
                    address,
                    port,
                },
            );
        }
    }
}

/// Inode, local address and port of a socket in the state `wanted`.
fn parse_line(line: &str, wanted: u8) -> Option<(u64, String, u16)> {
    let mut fields = line.split_ascii_whitespace();
    let local = fields.nth(1)?;
    let state = fields.nth(1)?;
    if u8::from_str_radix(state, 16).ok()? != wanted {
        return None;
    }
    let inode: u64 = fields.nth(5)?.parse().ok()?;
    let (address, port) = local.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    // Port 0: not bound. Inode 0: no longer belongs to any descriptor.
    if port == 0 || inode == 0 {
        return None;
    }
    Some((inode, parse_address(address)?, port))
}

/// An address as the kernel prints it: 32-bit words in hexadecimal, each in
/// the machine's byte order. IPv4 addresses of IPv6 sockets
/// (`::ffff:127.0.0.1`) are written like IPv4 ones.
fn parse_address(hex: &str) -> Option<String> {
    let word = |i: usize| -> Option<[u8; 4]> {
        let digits = hex.get(i * 8..(i + 1) * 8)?;
        Some(u32::from_str_radix(digits, 16).ok()?.to_ne_bytes())
    };
    match hex.len() {
        8 => Some(std::net::Ipv4Addr::from(word(0)?).to_string()),
        32 => {
            let mut bytes = [0; 16];
            for (i, chunk) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *chunk = word(i)?;
            }
            let address = std::net::Ipv6Addr::from(bytes);
            Some(match address.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => address.to_string(),
            })
        }
        _ => None,
    }
}

/// The listening sockets of rigtop's network namespace by inode; `None`
/// when the kernel does not tell.
fn read_sockets(roots: &SysRoots) -> Option<HashMap<u64, ListeningPort>> {
    let net = roots.proc.join("net");
    let mut sockets = HashMap::new();
    parse_table(
        &fs::read_to_string(net.join("tcp")).ok()?,
        "tcp",
        &mut sockets,
    );
    // The others can be missing (IPv6 turned off).
    for (file, protocol) in [("tcp6", "tcp"), ("udp", "udp"), ("udp6", "udp")] {
        if let Ok(text) = fs::read_to_string(net.join(file)) {
            parse_table(&text, protocol, &mut sockets);
        }
    }
    Some(sockets)
}

/// The inodes among `sockets` that `pid` has open. `None` when that cannot
/// be told: another user's process, one in another network namespace, or
/// one that is gone.
fn open_sockets(proc: &Path, pid: u32, sockets: &HashMap<u64, ListeningPort>) -> Option<Vec<u64>> {
    let process = proc.join(pid.to_string());
    let list = || -> io::Result<Vec<u64>> {
        let mut inodes: Vec<u64> = Vec::new();
        for entry in fs::read_dir(process.join("fd"))? {
            // A descriptor closed meanwhile is simply not open any more.
            let Ok(target) = fs::read_link(entry?.path()) else {
                continue;
            };
            let inode = target
                .to_str()
                .and_then(|t| t.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok());
            if let Some(inode) = inode.filter(|i| sockets.contains_key(i)) {
                inodes.push(inode);
            }
        }
        Ok(inodes)
    };
    let inodes = list().ok()?;
    // Its sockets are in another table: finding none means nothing.
    let namespace = |process: &Path| fs::read_link(process.join("ns/net")).ok();
    if inodes.is_empty() && namespace(&process) != namespace(&proc.join("self")) {
        return None;
    }
    Some(inodes)
}

/// Fills in [`ProcessInfo::listening`], remembering what each process has
/// open between samples.
#[derive(Debug, Default)]
pub struct PortTracker {
    last_refresh: Option<Instant>,
    last_rescan: Option<Instant>,
    /// The listening sockets at the last refresh; `None` when the kernel
    /// does not tell.
    sockets: Option<HashMap<u64, ListeningPort>>,
    /// Per pid: the process name when its descriptors were listed (another
    /// name means the pid was reused, or it started another program), and
    /// its listening sockets.
    open: HashMap<u32, (String, Option<Vec<u64>>)>,
    /// Sockets no visible process had open at the last rescan.
    unowned: HashSet<u64>,
}

impl PortTracker {
    /// Creates a tracker that knows no processes yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `listening` of the `processes`, and returns the ports whose
    /// process is not known (see
    /// [`Snapshot::unowned_ports`](crate::Snapshot::unowned_ports)).
    pub fn annotate(
        &mut self,
        roots: &SysRoots,
        processes: &mut [ProcessInfo],
        now: Instant,
    ) -> Option<Vec<ListeningPort>> {
        let due = |last: Option<Instant>, every| {
            last.is_none_or(|at: Instant| now.saturating_duration_since(at) >= every)
        };
        {
            let names: HashMap<u32, &str> =
                processes.iter().map(|p| (p.pid, p.name.as_str())).collect();
            self.open
                .retain(|pid, (name, _)| names.get(pid) == Some(&name.as_str()));
        }
        let mut rescanned = false;
        if due(self.last_refresh, REFRESH_EVERY) {
            self.last_refresh = Some(now);
            self.sockets = read_sockets(roots);
            let owned = self.owned();
            let new_socket = self
                .sockets
                .iter()
                .flat_map(HashMap::keys)
                .any(|inode| !owned.contains(inode) && !self.unowned.contains(inode));
            if new_socket || due(self.last_rescan, RESCAN_EVERY) {
                self.last_rescan = Some(now);
                self.open.clear();
                rescanned = true;
            }
        }
        let sockets = self.sockets.as_ref()?;

        // Kernel threads have no descriptors.
        for process in processes.iter_mut().filter(|p| !p.kernel_thread) {
            let (_, inodes) = self.open.entry(process.pid).or_insert_with(|| {
                (
                    process.name.clone(),
                    open_sockets(&roots.proc, process.pid, sockets),
                )
            });
            process.listening = inodes
                .as_ref()
                .map(|inodes| ports(inodes.iter().filter_map(|inode| sockets.get(inode))));
        }
        let owned = self.owned();
        if rescanned {
            self.unowned = sockets
                .keys()
                .filter(|inode| !owned.contains(inode))
                .copied()
                .collect();
        }
        // The owner of a socket not in `unowned` exited since the refresh;
        // the socket most likely went with it.
        Some(ports(
            sockets
                .iter()
                .filter(|(inode, _)| self.unowned.contains(inode) && !owned.contains(inode))
                .map(|(_, port)| port),
        ))
    }

    /// The sockets some visible process has open.
    fn owned(&self) -> HashSet<u64> {
        self.open
            .values()
            .filter_map(|(_, inodes)| inodes.as_ref())
            .flatten()
            .copied()
            .collect()
    }
}

/// The ports in order, each once (a server can have several sockets on the
/// same port, one per worker).
fn ports<'a>(found: impl Iterator<Item = &'a ListeningPort>) -> Vec<ListeningPort> {
    let mut ports: Vec<ListeningPort> = found.cloned().collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::testutil::{symlink, write};

    const HEADER: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";

    /// A line of a `/proc/net` table; `address` in the kernel's notation.
    fn line(address: &str, port: u16, state: &str, inode: u64) -> String {
        format!(
            "   0: {address}:{port:04X} 00000000:0000 {state} 00000000:00000000 00:00000000 \
             00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
        )
    }

    /// Bytes in network order as the kernel prints them on this machine.
    fn hex(bytes: &[u8]) -> String {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| format!("{:08X}", u32::from_ne_bytes(*c)))
            .collect()
    }

    fn port(protocol: &str, address: &str, port: u16) -> ListeningPort {
        ListeningPort {
            protocol: protocol.to_owned(),
            address: address.to_owned(),
            port,
        }
    }

    fn process(pid: u32, name: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn parses_addresses() {
        assert_eq!(parse_address(&hex(&[127, 0, 0, 1])).unwrap(), "127.0.0.1");
        assert_eq!(parse_address("00000000").unwrap(), "0.0.0.0");
        let v6 = |a: &str| hex(&a.parse::<std::net::Ipv6Addr>().unwrap().octets());
        assert_eq!(parse_address(&v6("::1")).unwrap(), "::1");
        assert_eq!(parse_address(&v6("::")).unwrap(), "::");
        assert_eq!(parse_address(&v6("2001:db8::10")).unwrap(), "2001:db8::10");
        assert_eq!(parse_address(&v6("::ffff:192.0.2.7")).unwrap(), "192.0.2.7");
        for broken in ["", "0100007", "0100007G", "0100007F0", "é000007"] {
            assert_eq!(parse_address(broken), None, "{broken}");
        }
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn parses_a_line_of_the_kernel() {
        let text = format!(
            "{HEADER}   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 \
             00000000  1000        0 48213 1 0000000000000000 100 0 0 10 0\n"
        );
        let mut sockets = HashMap::new();
        parse_table(&text, "tcp", &mut sockets);
        assert_eq!(
            sockets,
            HashMap::from([(48213, port("tcp", "127.0.0.1", 8080))])
        );
    }

    #[test]
    fn keeps_listening_sockets_and_skips_broken_lines() {
        let any = "00000000";
        let text = [
            HEADER,
            &line(any, 80, "0A", 1),
            &line(any, 81, "01", 2), // connected
            &line(any, 82, "0A", 0), // no descriptor left
            "\n",
            "   1: 00000000\n",
            "   1: 00000000:0050 00000000:0000 0A\n",
            "   1: 0000:0050 00000000:0000 0A 0:0 0:0 0 1000 0 7 1\n",
            "   1: 00000000:FFFFF 00000000:0000 0A 0:0 0:0 0 1000 0 7 1\n",
            "   1: 00000000:0050 00000000:0000 0A 0:0 0:0 0 1000 0 x 1\n",
            &line(any, 83, "0A", 3),
            "   1: 00000000:0054 0000", // cut off
        ]
        .concat();
        let mut sockets = HashMap::new();
        parse_table(&text, "tcp", &mut sockets);
        let mut found: Vec<(u64, u16)> = sockets.iter().map(|(i, p)| (*i, p.port)).collect();
        found.sort_unstable();
        assert_eq!(found, [(1, 80), (3, 83)]);

        // UDP: bound without a peer; not connected or unbound ones.
        let text = [
            HEADER,
            &line(any, 53, "07", 4),
            &line(any, 5353, "01", 5),
            &line(any, 0, "07", 6),
        ]
        .concat();
        let mut sockets = HashMap::new();
        parse_table(&text, "udp", &mut sockets);
        assert_eq!(sockets, HashMap::from([(4, port("udp", "0.0.0.0", 53))]));
        parse_table("", "udp", &mut sockets);
        assert_eq!(sockets.len(), 1);
    }

    /// A tree with process 10 listening on 8080 (twice) and UDP 53, 20
    /// without sockets, 30 of another user, 40 in a container.
    fn fixture() -> (tempfile::TempDir, SysRoots) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let any = "00000000";
        let tcp = [
            HEADER,
            &line(any, 8080, "0A", 100),
            &line(any, 8080, "0A", 101),
            &line(any, 22, "0A", 300),
        ]
        .concat();
        write(root, "net/tcp", &tcp);
        write(
            root,
            "net/udp",
            &format!("{HEADER}{}", line(any, 53, "07", 102)),
        );
        symlink(root, "self/ns/net", Path::new("net:[1]"));
        for (pid, namespace) in [(10, 1), (20, 1), (40, 2)] {
            symlink(
                root,
                &format!("{pid}/ns/net"),
                Path::new(&format!("net:[{namespace}]")),
            );
            symlink(root, &format!("{pid}/fd/0"), Path::new("/dev/null"));
        }
        for (fd, inode) in [(3, 100), (4, 101), (5, 102), (6, 999)] {
            open(root, 10, fd, inode);
        }
        open(root, 40, 3, 400);
        fs::create_dir(root.join("30")).unwrap();
        let roots = SysRoots {
            sys: root.to_path_buf(),
            proc: root.to_path_buf(),
        };
        (dir, roots)
    }

    /// Opens the socket `inode` in the process `pid`.
    fn open(root: &Path, pid: u32, fd: u32, inode: u64) {
        symlink(
            root,
            &format!("{pid}/fd/{fd}"),
            Path::new(&format!("socket:[{inode}]")),
        );
    }

    #[test]
    fn matches_sockets_with_processes() {
        let (_dir, roots) = fixture();
        let mut processes = vec![
            process(10, "server"),
            process(20, "shell"),
            process(30, "sshd"),
            process(40, "nginx"),
            process(50, "gone"),
            ProcessInfo {
                kernel_thread: true,
                ..process(2, "kthreadd")
            },
        ];
        let mut tracker = PortTracker::new();
        let unowned = tracker.annotate(&roots, &mut processes, Instant::now());
        assert_eq!(
            processes[0].listening,
            Some(vec![
                port("tcp", "0.0.0.0", 8080),
                port("udp", "0.0.0.0", 53)
            ])
        );
        assert_eq!(processes[1].listening, Some(Vec::new()), "listens nowhere");
        for unknown in &processes[2..] {
            assert_eq!(unknown.listening, None, "{} is unknown", unknown.name);
        }
        assert_eq!(unowned, Some(vec![port("tcp", "0.0.0.0", 22)]));
    }

    #[test]
    fn follows_changes_without_listing_every_descriptor_again() {
        let (dir, roots) = fixture();
        let root = dir.path();
        let mut tracker = PortTracker::new();
        let start = Instant::now();
        let mut sample = |secs: u64, processes: &[(u32, &str)]| {
            let mut processes: Vec<ProcessInfo> = processes
                .iter()
                .map(|(pid, name)| process(*pid, name))
                .collect();
            let unowned = tracker
                .annotate(&roots, &mut processes, start + Duration::from_secs(secs))
                .unwrap();
            let ports = |list: &[ListeningPort]| list.iter().map(|p| p.port).collect::<Vec<_>>();
            let listening: Vec<Option<Vec<u16>>> = processes
                .iter()
                .map(|p| p.listening.as_deref().map(ports))
                .collect();
            (listening, ports(&unowned))
        };
        let both = [(10, "server"), (20, "shell")];
        assert_eq!(
            sample(0, &both),
            (vec![Some(vec![8080, 53]), Some(vec![])], vec![22])
        );

        // The server's child has its socket too; a new process is looked at
        // in the next sample.
        symlink(root, "11/ns/net", Path::new("net:[1]"));
        open(root, 11, 3, 100);
        let three = [(10, "server"), (11, "server"), (20, "shell")];
        assert_eq!(sample(1, &three).0[1], Some(vec![8080]));

        // The shell starts to listen: seen with the next refresh.
        let table = fs::read_to_string(root.join("net/tcp")).unwrap();
        write(
            root,
            "net/tcp",
            &format!("{table}{}", line("00000000", 9000, "0A", 200)),
        );
        open(root, 20, 3, 200);
        assert_eq!(sample(2, &three).0[2], Some(vec![]));
        assert_eq!(sample(5, &three).0[2], Some(vec![9000]));

        // It stops, and its pid goes to another program.
        write(root, "net/tcp", &table);
        assert_eq!(sample(10, &three).0[2], Some(vec![]));
        let reused = [(10, "server"), (11, "server"), (20, "editor")];
        assert_eq!(sample(11, &reused).0[2], Some(vec![]));

        // The server exits between two refreshes: its sockets do not turn
        // into ones of an unknown process.
        assert_eq!(
            sample(12, &[(20, "editor")]),
            (vec![Some(vec![])], vec![22])
        );

        // A descriptor of a known socket handed over is found by the
        // regular rescan.
        assert_eq!(sample(20, &reused).0[2], Some(vec![]));
        open(root, 20, 7, 300);
        assert_eq!(sample(40, &reused).0[2], Some(vec![]));
        assert_eq!(
            sample(80, &reused),
            (
                vec![Some(vec![8080, 53]), Some(vec![8080]), Some(vec![22])],
                vec![]
            )
        );
    }

    #[test]
    fn unknown_without_the_kernels_table() {
        let dir = tempfile::tempdir().unwrap();
        let roots = SysRoots {
            sys: dir.path().to_path_buf(),
            proc: dir.path().to_path_buf(),
        };
        let mut processes = vec![process(10, "server")];
        let unowned = PortTracker::new().annotate(&roots, &mut processes, Instant::now());
        assert_eq!(unowned, None);
        assert_eq!(processes[0].listening, None);
    }
}
