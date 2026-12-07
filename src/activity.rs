//! Find out when another program uses the CDP port of a Chrome, and which program it is.
//!
//! A poll thread reads the TCP sockets of the browser process of each Chrome 20 times a second.
//! Each connected socket on the CDP port is the server side of one client connection. A
//! connection that the last poll did not see is a new connection, and a new connection is an
//! activity. For each new connection, the thread finds the process that has the client side of
//! the connection. Then it finds the Claude Code session that started that process.
//!
//! A connection that opens and closes between two polls stays unseen. A watcher thread for each
//! Chrome also receives the CDP event of each attach to a page, which catches most of these
//! connections. While a screencast of this app is attached to the page, Chrome sends no attach
//! event for a second client.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use libproc::libproc::bsd_info::BSDInfo;
use libproc::libproc::file_info::{ListFDs, ProcFDType, pidfdinfo};
use libproc::libproc::net_info::{SocketFDInfo, SocketInfoKind, TcpSIState};
use libproc::libproc::proc_pid::{self, listpidinfo, pidinfo};
use libproc::processes::{ProcFilter, pids_by_type};

use crate::cdp;

const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// An attach event within this time after a screencast of this app connected is from this app.
const OWN_ATTACH_WINDOW: Duration = Duration::from_secs(3);
/// The poll ignores each process whose name starts with this name, so that a second copy of the
/// app, for example a development build, does not count as a client.
const APP_NAME: &str = "chrome-monitor";
/// The label of a client whose process the poll did not find.
const UNKNOWN_CLIENT: &str = "unknown client";
/// The maximum number of parents that the search for a Claude Code session examines.
const MAX_ANCESTORS: usize = 32;

/// A Chrome that the poll watches: the pid of its browser process and its CDP port.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub chrome_pid: u32,
    pub port: u16,
}

/// The CDP use of one Chrome by other programs.
#[derive(Clone, Debug)]
pub struct Activity {
    /// The time when this app started to watch the Chrome.
    pub watched_since: Instant,
    /// The time of the last new connection or attach.
    pub last: Option<Instant>,
    /// The label of the client of the last new connection whose process the poll found: the name
    /// of its Claude Code session, or the name of the process.
    pub last_client: Option<String>,
    /// The labels of the clients that are connected now.
    pub connected: Vec<String>,
}

impl Activity {
    fn new() -> Self {
        Self { watched_since: Instant::now(), last: None, last_client: None, connected: Vec::new() }
    }

    /// True while a client is connected, and for `idle_after` after the last activity.
    pub fn active(&self, idle_after: Duration) -> bool {
        !self.connected.is_empty() || self.last.is_some_and(|last| last.elapsed() < idle_after)
    }

    /// The time since the last activity. When the app saw no activity, the time since the app
    /// started to watch, and `true`: the real idle time can be longer.
    pub fn idle(&self) -> (Duration, bool) {
        match self.last {
            Some(last) => (last.elapsed(), false),
            None => (self.watched_since.elapsed(), true),
        }
    }
}

/// The activity of each CDP port. The scan thread sets the targets, the poll thread and the
/// watcher threads record the activity, and the UI reads it.
#[derive(Clone, Default)]
pub struct ActivityLog(Arc<Mutex<LogState>>);

#[derive(Default)]
struct LogState {
    targets: Vec<Target>,
    ports: HashMap<u16, Activity>,
    /// The last time that a screencast of this app connected to a page, by CDP port.
    own_connects: HashMap<u16, Instant>,
}

impl ActivityLog {
    /// Set the Chrome instances to watch. Forget the activity of the other ports.
    pub fn set_targets(&self, targets: Vec<Target>) {
        let mut state = self.0.lock().unwrap();
        state.ports.retain(|port, _| targets.iter().any(|target| target.port == *port));
        for target in &targets {
            state.ports.entry(target.port).or_insert_with(Activity::new);
        }
        state.targets = targets;
    }

    pub fn get(&self, port: u16) -> Option<Activity> {
        self.0.lock().unwrap().ports.get(&port).cloned()
    }

    /// A screencast calls this function before it connects to a page.
    pub fn own_connect(&self, port: u16) {
        self.0.lock().unwrap().own_connects.insert(port, Instant::now());
    }

    fn targets(&self) -> Vec<Target> {
        self.0.lock().unwrap().targets.clone()
    }

    /// Record an attach event. Return true when the attach is not from this app.
    fn attach(&self, port: u16) -> bool {
        let mut state = self.0.lock().unwrap();
        let own = state.own_connects.get(&port).is_some_and(|time| time.elapsed() < OWN_ATTACH_WINDOW);
        let Some(activity) = state.ports.get_mut(&port).filter(|_| !own) else { return false };
        activity.last = Some(Instant::now());
        true
    }

    /// Record the result of one poll of a port. Return true when the activity changed.
    fn record(&self, port: u16, new_clients: &[Option<String>], connected: Vec<String>) -> bool {
        let mut state = self.0.lock().unwrap();
        let Some(activity) = state.ports.get_mut(&port) else { return false };
        let mut changed = activity.connected != connected;
        activity.connected = connected;
        if !new_clients.is_empty() {
            activity.last = Some(Instant::now());
            if let Some(label) = new_clients.iter().flatten().last() {
                activity.last_client = Some(label.clone());
            }
            changed = true;
        }
        changed
    }
}

/// The function that the threads call with the CDP port after each change of its activity.
type OnChange = Arc<dyn Fn(u16) + Send + Sync>;

/// Start the thread that polls the sockets and the watcher threads.
pub fn start(log: ActivityLog, on_change: impl Fn(u16) + Send + Sync + 'static) -> Result<(), String> {
    let on_change: OnChange = Arc::new(on_change);
    std::thread::Builder::new()
        .name("activity".to_owned())
        .spawn(move || {
            let mut poller = Poller::new();
            let mut watchers = Watchers::default();
            loop {
                for port in poller.poll(&log) {
                    on_change(port);
                }
                let ports: Vec<u16> = log.targets().iter().map(|target| target.port).collect();
                watchers.sync(&ports, &log, &on_change);
                std::thread::sleep(POLL_INTERVAL);
            }
        })
        .map(|_| ())
        .map_err(|error| format!("Could not start the activity thread: {error}"))
}

/// The client side of a connection that the poll saw.
enum Peer {
    /// A connection of this app.
    Own,
    /// A connection of another program, with its label. `None` when the poll did not find the
    /// process.
    Client(Option<String>),
}

pub struct Poller {
    own_pid: u32,
    own_uid: Option<u32>,
    /// The connections of each port, by the port of the client side.
    peers: HashMap<u16, HashMap<u16, Peer>>,
}

impl Poller {
    pub fn new() -> Self {
        let own_pid = std::process::id();
        let own_uid = pidinfo::<BSDInfo>(own_pid as i32, 0).ok().map(|info| info.pbi_uid);
        Self { own_pid, own_uid, peers: HashMap::new() }
    }

    /// Read the connections of each target once. Return the ports whose activity changed.
    pub fn poll(&mut self, log: &ActivityLog) -> Vec<u16> {
        let targets = log.targets();
        self.peers.retain(|port, _| targets.iter().any(|target| target.port == *port));
        let mut changed = Vec::new();
        for target in targets {
            // The Chrome can stop between the scan and the poll. The next scan removes it.
            let Ok(current) = server_peers(target.chrome_pid, target.port) else { continue };
            let known = self.peers.entry(target.port).or_default();
            known.retain(|peer, _| current.contains(peer));
            let new: Vec<u16> = current.iter().copied().filter(|peer| !known.contains_key(peer)).collect();
            let mut new_clients = Vec::new();
            if !new.is_empty() {
                let owners = client_owners(&new, target.port, self.own_uid);
                for peer in new {
                    let entry = match owners.get(&peer) {
                        Some(&pid) if is_app(pid, self.own_pid) => Peer::Own,
                        Some(&pid) => Peer::Client(Some(client_label(pid))),
                        None => Peer::Client(None),
                    };
                    if let Peer::Client(label) = &entry {
                        new_clients.push(label.clone());
                    }
                    known.insert(peer, entry);
                }
            }
            let mut connected: Vec<String> = known
                .values()
                .filter_map(|peer| match peer {
                    Peer::Own => None,
                    Peer::Client(label) => Some(label.clone().unwrap_or_else(|| UNKNOWN_CLIENT.to_owned())),
                })
                .collect();
            connected.sort();
            connected.dedup();
            if log.record(target.port, &new_clients, connected) {
                changed.push(target.port);
            }
        }
        changed
    }
}

/// True when the process is this app or another copy of it.
fn is_app(pid: u32, own_pid: u32) -> bool {
    pid == own_pid || proc_pid::name(pid as i32).is_ok_and(|name| name.starts_with(APP_NAME))
}

/// One TCP socket of a process. The ports are in host byte order.
struct TcpSocket {
    local_port: u16,
    remote_port: u16,
    established: bool,
}

fn tcp_sockets(pid: u32) -> Result<Vec<TcpSocket>, String> {
    let info = pidinfo::<BSDInfo>(pid as i32, 0)?;
    let fds = listpidinfo::<ListFDs>(pid as i32, info.pbi_nfiles as usize)?;
    let mut sockets = Vec::new();
    for fd in fds {
        if !matches!(ProcFDType::from(fd.proc_fdtype), ProcFDType::Socket) {
            continue;
        }
        // The process can close the descriptor between the two calls.
        let Ok(socket) = pidfdinfo::<SocketFDInfo>(pid as i32, fd.proc_fd) else { continue };
        if !matches!(SocketInfoKind::from(socket.psi.soi_kind), SocketInfoKind::Tcp) {
            continue;
        }
        // SAFETY: `soi_kind` is TCP, so the kernel filled the `pri_tcp` variant of the union. All
        // the variants are structs of plain integers, so each bit pattern is a valid value.
        let tcp = unsafe { socket.psi.soi_proto.pri_tcp };
        sockets.push(TcpSocket {
            // The kernel stores the ports in network byte order in an int.
            local_port: u16::from_be(tcp.tcpsi_ini.insi_lport as u16),
            remote_port: u16::from_be(tcp.tcpsi_ini.insi_fport as u16),
            established: matches!(TcpSIState::from(tcp.tcpsi_state), TcpSIState::Established),
        });
    }
    Ok(sockets)
}

/// The client ports of the connections to the CDP port of a Chrome.
fn server_peers(chrome_pid: u32, port: u16) -> Result<HashSet<u16>, String> {
    Ok(tcp_sockets(chrome_pid)?
        .into_iter()
        .filter(|socket| socket.local_port == port && socket.established)
        .map(|socket| socket.remote_port)
        .collect())
}

/// Find the process that has the client side of each connection in `peers`. The function
/// examines only the processes of this user, because macOS refuses the sockets of other users.
fn client_owners(peers: &[u16], port: u16, own_uid: Option<u32>) -> HashMap<u16, u32> {
    let mut owners = HashMap::new();
    let Ok(pids) = pids_by_type(ProcFilter::All) else { return owners };
    for pid in pids {
        let same_user = pidinfo::<BSDInfo>(pid as i32, 0).is_ok_and(|info| Some(info.pbi_uid) == own_uid);
        if !same_user {
            continue;
        }
        for socket in tcp_sockets(pid).unwrap_or_default() {
            if socket.remote_port == port && peers.contains(&socket.local_port) {
                owners.insert(socket.local_port, pid);
            }
        }
        if owners.len() == peers.len() {
            break;
        }
    }
    owners
}

/// The name of the Claude Code session that started the process, or the name of the process.
fn client_label(pid: u32) -> String {
    let sessions = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude/sessions"));
    let mut current = pid;
    for _ in 0..MAX_ANCESTORS {
        if let Some(name) = sessions.as_ref().and_then(|sessions| session_name(sessions, current)) {
            return name;
        }
        match pidinfo::<BSDInfo>(current as i32, 0) {
            Ok(info) if info.pbi_ppid > 1 => current = info.pbi_ppid,
            _ => break,
        }
    }
    proc_pid::name(pid as i32).unwrap_or_else(|_| UNKNOWN_CLIENT.to_owned())
}

/// Claude Code writes `~/.claude/sessions/<pid>.json` for each session process. The file has the
/// name of the session.
fn session_name(sessions: &std::path::Path, pid: u32) -> Option<String> {
    let bytes = std::fs::read(sessions.join(format!("{pid}.json"))).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let name = value.get("name").and_then(|name| name.as_str()).unwrap_or("Claude Code session");
    Some(name.to_owned())
}

/// One watcher thread for each CDP port.
#[derive(Default)]
struct Watchers(HashMap<u16, Watcher>);

struct Watcher {
    stop: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Watchers {
    /// Start a watcher for each port that has none, or whose watcher ended. Stop the watchers of
    /// the other ports.
    fn sync(&mut self, ports: &[u16], log: &ActivityLog, on_change: &OnChange) {
        self.0.retain(|port, watcher| ports.contains(port) && !watcher.ended.load(Ordering::Relaxed));
        for &port in ports {
            self.0.entry(port).or_insert_with(|| {
                let (stop, ended) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
                let (thread_stop, thread_ended, thread_log, thread_on_change) = (stop.clone(), ended.clone(), log.clone(), on_change.clone());
                let spawned = std::thread::Builder::new().name(format!("watch {port}")).spawn(move || {
                    let on_attach = || {
                        if thread_log.attach(port) {
                            thread_on_change(port);
                        }
                    };
                    if let Err(error) = cdp::watch_attaches(port, &thread_stop, on_attach) {
                        eprintln!("The watcher of CDP port {port} ended: {error}");
                    }
                    thread_ended.store(true, Ordering::Relaxed);
                });
                if let Err(error) = spawned {
                    eprintln!("Could not start the watcher thread: {error}");
                    ended.store(true, Ordering::Relaxed);
                }
                Watcher { stop, ended }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_an_attach_shortly_after_an_own_connect() {
        let log = ActivityLog::default();
        log.set_targets(vec![Target { chrome_pid: 1, port: 9398 }, Target { chrome_pid: 2, port: 57348 }]);
        log.own_connect(9398);
        assert!(!log.attach(9398));
        assert_eq!(log.get(9398).unwrap().last, None);
        assert!(log.attach(57348));
        assert!(log.get(57348).unwrap().last.is_some());
    }

    #[test]
    fn finds_the_client_of_a_local_connection() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _accepted = server.accept().unwrap();
        let own_pid = std::process::id();
        let peers = server_peers(own_pid, port).unwrap();
        let client_port = client.local_addr().unwrap().port();
        assert_eq!(peers, HashSet::from([client_port]));
        let own_uid = pidinfo::<BSDInfo>(own_pid as i32, 0).ok().map(|info| info.pbi_uid);
        assert_eq!(client_owners(&[client_port], port, own_uid), HashMap::from([(client_port, own_pid)]));
    }
}
