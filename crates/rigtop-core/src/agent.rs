//! The agent protocol for remote monitoring, and the agent loop itself.
//!
//! A client runs `ssh host rigtop --agent`; the agent writes snapshots to
//! stdout and reads commands from stdin. Both directions use JSON Lines: one
//! JSON object per line, tagged by `"type"`:
//!
//! ```text
//! agent  -> client  {"type":"hello","protocol":1,"version":"0.1.0","features":["watch_processes"]}
//! agent  -> client  {"type":"snapshot","snapshot":{...}}
//! client -> agent   {"type":"set_interval","ms":2000}
//! client -> agent   {"type":"set_process_limit","limit":10}
//! client -> agent   {"type":"watch_processes","pids":[1234]}
//! client -> agent   {"type":"signal","pid":1234,"signal":"Terminate"}
//! agent  -> client  {"type":"signal_result","pid":1234,"signal":"Terminate","error":null}
//! ```
//!
//! The agent exits when stdin reaches end of file, so it never outlives the
//! SSH connection that started it.

use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::snapshot::Snapshot;
use crate::source::{DataSource, MIN_POLL_INTERVAL, ProcessSignal};

/// Version of the wire format. Bumped on incompatible changes; adding
/// fields to snapshots does not need a bump (all snapshot types default
/// missing fields).
pub const PROTOCOL_VERSION: u32 = 1;

/// [`AgentMessage::Hello`] feature: the agent understands
/// [`ClientMessage::WatchProcesses`] (0.19 and later). Older agents answer
/// commands they do not know with an error, so clients check first.
pub const FEATURE_WATCH_PROCESSES: &str = "watch_processes";

/// The agent finds processes by name for [`ClientMessage::WatchProcesses`]
/// (`names`); agents before 0.21 ignore them.
pub const FEATURE_WATCH_PROCESS_NAMES: &str = "watch_process_names";

/// The agent pauses, resumes and renices processes
/// ([`ProcessSignal::is_control`]; 0.22 and later); older agents cannot
/// read those signals.
pub const FEATURE_PROCESS_CONTROL: &str = "process_control";

/// The agent answers [`ClientMessage::Ping`] (0.23 and later), so the
/// client can tell the round trip of the link.
pub const FEATURE_PING: &str = "ping";

/// The agent looks up its host's public address on
/// [`ClientMessage::SetPublicIp`] (0.28 and later).
pub const FEATURE_PUBLIC_IP: &str = "public_ip";

/// Messages from the agent to the client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    /// First message after start-up.
    Hello {
        /// [`PROTOCOL_VERSION`] of the agent.
        protocol: u32,
        /// rigtop version of the agent.
        version: String,
        /// Commands added since protocol 1 that the agent understands
        /// (e.g. [`FEATURE_WATCH_PROCESSES`]); empty before 0.19.
        #[serde(default)]
        features: Vec<String>,
    },
    /// A new measurement.
    Snapshot {
        /// The measurement (processes possibly limited, see
        /// [`ClientMessage::SetProcessLimit`]).
        snapshot: Box<Snapshot>,
    },
    /// Answer to [`ClientMessage::Ping`], at once.
    Pong { id: u64 },
    /// Outcome of a [`ClientMessage::Signal`].
    SignalResult {
        pid: u32,
        signal: ProcessSignal,
        /// `None` on success.
        error: Option<String>,
    },
    /// A problem the agent wants to report without exiting.
    Error { message: String },
}

/// Messages from the client to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Change the sampling interval.
    SetInterval { ms: u64 },
    /// Send only the top `limit` processes by CPU (`None`: all). Used for
    /// hosts shown in an overview rather than in detail.
    SetProcessLimit { limit: Option<usize> },
    /// Always send these processes, and list them in
    /// [`Snapshot::watched_pids`], so the client can tell when they exit.
    /// Only for agents with [`FEATURE_WATCH_PROCESSES`]. `names`: also
    /// watch every process they match (see
    /// [`crate::DataSource::watch_process_names`]), for agents with
    /// [`FEATURE_WATCH_PROCESS_NAMES`].
    WatchProcesses {
        pids: Vec<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        names: Vec<String>,
    },
    /// Send a signal to a process on the agent's host.
    Signal { pid: u32, signal: ProcessSignal },
    /// Answer with [`AgentMessage::Pong`] (agents with [`FEATURE_PING`]).
    Ping { id: u64 },
    /// Look up the host's public address at `url` every `interval_secs`
    /// and put it in snapshots (`url: None`: stop). Only for agents with
    /// [`FEATURE_PUBLIC_IP`].
    SetPublicIp {
        url: Option<String>,
        interval_secs: u64,
    },
}

/// Writes one message as a JSON line and flushes it.
pub fn write_message<W: Write, M: Serialize>(writer: &mut W, message: &M) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, message)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

/// What the stdin reader thread hands to the agent loop.
enum Input {
    Command(ClientMessage),
    Invalid(String),
    Closed,
}

/// Runs the agent until `input` is closed or `output` fails.
///
/// `source` is polled every `interval` (changeable by the client); each
/// snapshot is written to `output`. Commands are read from `input` on a
/// separate thread.
pub fn run_agent<S, R, W>(
    mut source: S,
    mut interval: Duration,
    input: R,
    mut output: W,
) -> io::Result<()>
where
    S: DataSource,
    R: BufRead + Send + 'static,
    W: Write,
{
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("rigtop-agent-input".to_owned())
        .spawn(move || {
            for line in input.lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                let message = match serde_json::from_str::<ClientMessage>(&line) {
                    Ok(command) => Input::Command(command),
                    Err(err) => Input::Invalid(format!("invalid command {line:?}: {err}")),
                };
                if tx.send(message).is_err() {
                    return;
                }
            }
            let _ = tx.send(Input::Closed);
        })?;

    let hello = AgentMessage::Hello {
        protocol: PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        features: vec![
            FEATURE_WATCH_PROCESSES.to_owned(),
            FEATURE_WATCH_PROCESS_NAMES.to_owned(),
            FEATURE_PROCESS_CONTROL.to_owned(),
            FEATURE_PING.to_owned(),
            FEATURE_PUBLIC_IP.to_owned(),
        ],
    };
    // A failed write means the client went away: stop quietly.
    if write_message(&mut output, &hello).is_err() {
        return Ok(());
    }

    let mut process_limit: Option<usize> = None;
    let mut last_poll = Instant::now();
    let mut next_poll = last_poll + MIN_POLL_INTERVAL;
    let mut polled = false;
    loop {
        let timeout = next_poll.saturating_duration_since(Instant::now());
        let reply = match rx.recv_timeout(timeout) {
            Ok(Input::Command(ClientMessage::SetInterval { ms })) => {
                interval = Duration::from_millis(ms).max(MIN_POLL_INTERVAL);
                // The first sample comes at once, however long the interval:
                // the client is waiting for it.
                if polled {
                    next_poll = last_poll + interval;
                }
                None
            }
            Ok(Input::Command(ClientMessage::SetProcessLimit { limit })) => {
                process_limit = limit;
                // The source can skip work only the full list needs.
                source.set_process_limit(limit);
                None
            }
            Ok(Input::Command(ClientMessage::WatchProcesses { pids, names })) => {
                source.watch_processes(pids);
                source.watch_process_names(names);
                None
            }
            Ok(Input::Command(ClientMessage::Signal { pid, signal })) => {
                let error = source
                    .signal_process(pid, signal)
                    .err()
                    .map(|e| e.to_string());
                Some(AgentMessage::SignalResult { pid, signal, error })
            }
            Ok(Input::Command(ClientMessage::Ping { id })) => Some(AgentMessage::Pong { id }),
            Ok(Input::Command(ClientMessage::SetPublicIp { url, interval_secs })) => {
                source.set_public_ip(url.map(|url| crate::public_ip::PublicIpLookup {
                    url,
                    interval: Duration::from_secs(interval_secs),
                }));
                None
            }
            Ok(Input::Invalid(message)) => Some(AgentMessage::Error { message }),
            Ok(Input::Closed) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                let message = match source.poll() {
                    Ok(mut snapshot) => {
                        if let Some(limit) = process_limit {
                            snapshot.truncate_processes(limit);
                        }
                        AgentMessage::Snapshot {
                            snapshot: Box::new(snapshot),
                        }
                    }
                    Err(err) => AgentMessage::Error {
                        message: err.to_string(),
                    },
                };
                last_poll = Instant::now();
                polled = true;
                next_poll = (next_poll + interval).max(last_poll + MIN_POLL_INTERVAL);
                Some(message)
            }
        };
        if let Some(message) = reply
            && write_message(&mut output, &message).is_err()
        {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::ProcessInfo;
    use crate::source::SourceError;
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FakeSource {
        watched_pids: Vec<u32>,
        /// The last public address lookup asked for, seen after the run.
        public_ip: Arc<Mutex<Option<crate::public_ip::PublicIpLookup>>>,
    }

    impl DataSource for FakeSource {
        fn poll(&mut self) -> Result<Snapshot, SourceError> {
            Ok(Snapshot {
                watched_pids: self.watched_pids.clone(),
                processes: (1..=20)
                    .map(|pid| ProcessInfo {
                        pid,
                        cpu_percent: pid as f32,
                        ..Default::default()
                    })
                    .collect(),
                process_count: 20,
                ..Default::default()
            })
        }

        fn signal_process(&mut self, pid: u32, _signal: ProcessSignal) -> Result<(), SourceError> {
            if pid == 1 {
                Err(SourceError::Disconnected("denied".to_owned()))
            } else {
                Ok(())
            }
        }

        fn watch_processes(&mut self, pids: Vec<u32>) {
            self.watched_pids = pids;
        }

        fn set_public_ip(&mut self, lookup: Option<crate::public_ip::PublicIpLookup>) {
            *self.public_ip.lock().unwrap() = lookup;
        }
    }

    /// A writer whose contents can be read after the agent has finished.
    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn messages_round_trip_as_tagged_json() {
        let command = ClientMessage::Signal {
            pid: 42,
            signal: ProcessSignal::Kill,
        };
        let line = serde_json::to_string(&command).unwrap();
        assert_eq!(line, r#"{"type":"signal","pid":42,"signal":"Kill"}"#);
        assert_eq!(
            serde_json::from_str::<ClientMessage>(&line).unwrap(),
            command
        );
        let limit: ClientMessage =
            serde_json::from_str(r#"{"type":"set_process_limit","limit":null}"#).unwrap();
        assert_eq!(limit, ClientMessage::SetProcessLimit { limit: None });

        // Names are left out when empty, as 0.19 and 0.20 clients send it.
        let watch = ClientMessage::WatchProcesses {
            pids: vec![7],
            names: Vec::new(),
        };
        let line = serde_json::to_string(&watch).unwrap();
        assert_eq!(line, r#"{"type":"watch_processes","pids":[7]}"#);
        assert_eq!(serde_json::from_str::<ClientMessage>(&line).unwrap(), watch);
        let named: ClientMessage =
            serde_json::from_str(r#"{"type":"watch_processes","pids":[],"names":["rsync"]}"#)
                .unwrap();
        assert_eq!(
            named,
            ClientMessage::WatchProcesses {
                pids: Vec::new(),
                names: vec!["rsync".to_owned()]
            }
        );
    }

    #[test]
    fn agent_answers_commands_and_stops_at_end_of_input() {
        // Commands are processed before the first poll (which waits
        // MIN_POLL_INTERVAL); end of input stops the agent.
        let input = Cursor::new(
            "{\"type\":\"ping\",\"id\":7}\n\
             {\"type\":\"set_public_ip\",\"url\":\"https://ip.example/\",\"interval_secs\":600}\n\
             {\"type\":\"set_process_limit\",\"limit\":3}\n\
             {\"type\":\"signal\",\"pid\":1,\"signal\":\"Terminate\"}\n\
             not json\n",
        );
        let output = SharedBuffer::default();
        let source = FakeSource::default();
        let public_ip = source.public_ip.clone();
        run_agent(source, Duration::from_secs(1), input, output.clone()).unwrap();
        // The public address lookup reaches the source; it has no answer.
        assert_eq!(
            *public_ip.lock().unwrap(),
            Some(crate::public_ip::PublicIpLookup {
                url: "https://ip.example/".to_owned(),
                interval: Duration::from_secs(600),
            })
        );

        let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
        let messages: Vec<AgentMessage> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(matches!(
            &messages[0],
            AgentMessage::Hello {
                protocol: PROTOCOL_VERSION,
                features,
                ..
            } if features.iter().any(|f| f == FEATURE_WATCH_PROCESSES)
                && features.iter().any(|f| f == FEATURE_PING)
                && features.iter().any(|f| f == FEATURE_PUBLIC_IP)
        ));
        assert!(matches!(&messages[1], AgentMessage::Pong { id: 7 }));
        assert!(matches!(
            &messages[2],
            AgentMessage::SignalResult { pid: 1, error: Some(e), .. } if e.contains("denied")
        ));
        assert!(
            matches!(&messages[3], AgentMessage::Error { message } if message.contains("invalid command"))
        );
        assert_eq!(
            messages.len(),
            4,
            "no snapshot before the first interval: {text}"
        );
    }

    #[test]
    fn snapshots_respect_the_process_limit() {
        // Keep the input open (a pipe) until a snapshot has arrived.
        let (reader, mut writer) = std::io::pipe().unwrap();
        let output = SharedBuffer::default();
        let out = output.clone();
        let agent = thread::spawn(move || {
            run_agent(
                FakeSource::default(),
                MIN_POLL_INTERVAL,
                io::BufReader::new(reader),
                out,
            )
        });
        writeln!(writer, r#"{{"type":"set_process_limit","limit":3}}"#).unwrap();
        // pid 2 uses little CPU but is watched: sent anyway.
        writeln!(writer, r#"{{"type":"watch_processes","pids":[2]}}"#).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let snapshot = loop {
            let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
            let found = text.lines().find_map(|l| match serde_json::from_str(l) {
                Ok(AgentMessage::Snapshot { snapshot }) => Some(snapshot),
                _ => None,
            });
            if let Some(snapshot) = found {
                break snapshot;
            }
            assert!(Instant::now() < deadline, "no snapshot: {text}");
            thread::sleep(Duration::from_millis(20));
        };
        let pids: Vec<u32> = snapshot.processes.iter().map(|p| p.pid).collect();
        assert_eq!(pids, [20, 19, 18, 2], "top CPU first, then watched ones");
        assert_eq!(snapshot.watched_pids, [2]);
        assert_eq!(snapshot.process_count, 20);
        drop(writer);
        agent.join().unwrap().unwrap();
    }
}
