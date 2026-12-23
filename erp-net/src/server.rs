//! The main PC: answers the other PCs.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use erp_core::api::{self, App};
use erp_core::VERSION;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{json, Value};

use crate::code::{name_of, Code};
use crate::wire::{main_side, receive, send, send_bytes, Answer, Ask, Hello, Welcome, CALL_SIZE, HELLO_SIZE};
use crate::{lock, pc_name, Share, WAS_DONE, WRONG_CODE};

const MOST_LINES: usize = 100;
/// Time for a new connection to show the code.
const HELLO_TIME: Duration = Duration::from_secs(10);
/// Every other PC asks for news well within this time, so a silent one is gone.
const QUIET: Duration = Duration::from_secs(90);
/// How long a PC may be away and still carry on without signing in again.
const FORGET: Duration = Duration::from_secs(12 * 60 * 60);
/// Changes whose answers are kept, in case the connection breaks before they arrive.
const KEPT: usize = 16;

/// Shares the data until it is dropped.
pub struct Server {
    office: Arc<Office>,
    waiting: Option<JoinHandle<()>>,
    pub address: SocketAddr,
    pub code: Code,
}

struct Office {
    app: App,
    tls: Arc<ServerConfig>,
    pass: [u8; 5],
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    lines: Mutex<HashMap<u64, Line>>,
    /// Wrong passwords in the last minute, by address.
    wrong: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    stopped: AtomicBool,
}

/// One connection.
struct Line {
    tcp: TcpStream,
    since: Instant,
    /// Has shown the code.
    welcome: bool,
}

/// One window on another PC. It outlives its connection, so a short break does not sign anyone out.
struct Session {
    pc: String,
    state: Mutex<State>,
    /// Separate, so that listing the PCs does not wait for a running call.
    seat: Mutex<Seat>,
}

struct State {
    app: App,
    /// Counts the connections. A request that arrives late on an older one is not run.
    turn: u64,
    done: VecDeque<(u64, Arc<Vec<u8>>)>,
}

struct Seat {
    user: String,
    /// The turn of the open connection; 0 if there is none.
    turn: u64,
    last: Instant,
}

impl Server {
    /// Share the data of `app` with every PC that knows the code.
    pub fn start(app: &App, share: &Share) -> Result<Self, String> {
        let (tls, public) = main_side(&share.key).map_err(|e| e.to_string())?;
        let failed = |e: io::Error| match e.kind() {
            io::ErrorKind::AddrInUse => format!("Mini ERP seems to be open twice on this PC. The other window shares the data, so close this one. If there is no other window, another program already uses {}.", share.listen),
            _ => format!("Windows does not let Mini ERP use the network at {}: {e}", share.listen),
        };
        let listener = TcpListener::bind(&share.listen).map_err(failed)?;
        listener.set_nonblocking(true).map_err(failed)?;
        let address = listener.local_addr().map_err(failed)?;
        let office = Arc::new(Office {
            app: app.on_pc("another PC"),
            tls,
            pass: share.pass,
            sessions: Mutex::default(),
            lines: Mutex::default(),
            wrong: Mutex::default(),
            stopped: AtomicBool::new(false),
        });
        let waiting = thread::spawn({
            let office = Arc::clone(&office);
            move || office.listen(listener)
        });
        Ok(Server { office, waiting: Some(waiting), address, code: Code { main_pc: name_of(&public), pass: share.pass } })
    }

    /// The PCs that are connected now, and who is signed in there.
    pub fn pcs(&self) -> Vec<Value> {
        let sessions = lock(&self.office.sessions);
        let mut list: Vec<_> = sessions.values().filter(|s| lock(&s.seat).turn != 0).map(|s| (s.pc.clone(), lock(&s.seat).user.clone())).collect();
        list.sort();
        list.into_iter().map(|(pc, user)| json!({ "pc": pc, "user": user })).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.office.stopped.store(true, Ordering::SeqCst);
        if let Some(t) = self.waiting.take() {
            let _ = t.join(); // so that the port is free again
        }
        for line in lock(&self.office.lines).values() {
            let _ = line.tcp.shutdown(Shutdown::Both);
        }
    }
}

impl Office {
    fn listen(self: Arc<Self>, listener: TcpListener) {
        stay_awake();
        let (mut n, mut tidied) = (0, Instant::now());
        while !self.stopped.load(Ordering::SeqCst) {
            if tidied.elapsed() > Duration::from_secs(1) {
                self.tidy();
                tidied = Instant::now();
            }
            let Ok((tcp, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(50)); // nobody is waiting
                continue;
            };
            let mut lines = lock(&self.lines);
            let (true, Ok(copy), Ok(())) = (lines.len() < MOST_LINES, tcp.try_clone(), tcp.set_nonblocking(false)) else {
                continue; // closes the new connection
            };
            n += 1;
            lines.insert(n, Line { tcp: copy, since: Instant::now(), welcome: false });
            drop(lines);
            let office = Arc::clone(&self);
            thread::spawn(move || {
                let open = Open { office: &office, n };
                let _ = open.office.serve(n, tcp);
            });
        }
    }

    /// Close connections that never showed the code, and forget PCs that have been away for long.
    fn tidy(&self) {
        for line in lock(&self.lines).values().filter(|l| !l.welcome && l.since.elapsed() > HELLO_TIME) {
            let _ = line.tcp.shutdown(Shutdown::Both);
        }
        lock(&self.sessions).retain(|_, s| {
            let seat = lock(&s.seat);
            seat.turn != 0 || seat.last.elapsed() < if seat.user.is_empty() { HELLO_TIME } else { FORGET }
        });
    }

    /// One connection, from the first message to the end.
    fn serve(&self, n: u64, tcp: TcpStream) -> io::Result<()> {
        let from = tcp.peer_addr()?.ip();
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(HELLO_TIME))?;
        tcp.set_write_timeout(Some(QUIET))?;
        let mut line = StreamOwned::new(ServerConnection::new(Arc::clone(&self.tls)).map_err(io::Error::other)?, tcp);
        let hello: Hello = receive(&mut line, HELLO_SIZE)?;
        if hello.pass.iter().zip(&self.pass).fold(0, |all, (a, b)| all | (a ^ b)) != 0 {
            thread::sleep(Duration::from_secs(1)); // makes guessing hopeless
            return send(&mut line, &Welcome::No(WRONG_CODE.into()));
        }
        if hello.version != VERSION {
            return send(&mut line, &Welcome::No(format!("The main PC has Mini ERP {VERSION}, but this PC has {}. Install the same version on both.", hello.version)));
        }
        let (name, session, fresh) = self.session(&hello, from);
        // Waits for a call that is still running on the connection that broke.
        let turn = {
            let mut state = lock(&session.state);
            state.turn += 1;
            lock(&session.seat).turn = state.turn;
            state.turn
        };
        let _end = End { session: &session, turn };
        if let Some(l) = lock(&self.lines).get_mut(&n) {
            l.welcome = true;
        }
        send(&mut line, &Welcome::In { session: name, fresh, pc: pc_name(), also: own_addresses() })?;
        line.sock.set_read_timeout(Some(QUIET))?;
        loop {
            let ask: Ask = receive(&mut line, CALL_SIZE)?;
            let Some(answer) = self.answer(&session, turn, &ask, from) else { return Ok(()) };
            send_bytes(&mut line, &answer)?;
        }
    }

    /// The session the PC had before, or a new one.
    fn session(&self, hello: &Hello, from: IpAddr) -> (String, Arc<Session>, bool) {
        let mut sessions = lock(&self.sessions);
        if let Some((name, s)) = hello.session.as_ref().and_then(|name| sessions.get_key_value(name)) {
            lock(&s.seat).last = Instant::now(); // or `tidy` could forget it at this very moment
            return (name.clone(), Arc::clone(s), false);
        }
        let mut secret = [0u8; 16];
        SystemRandom::new().fill(&mut secret).expect("Windows supplies random numbers");
        let name: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        let pc: String = hello.pc.chars().filter(|c| c.is_alphanumeric() || "-_ .".contains(*c)).take(40).collect();
        let pc = format!("{pc}, {from}");
        let state = State { app: self.app.on_pc(&pc), turn: 0, done: VecDeque::new() };
        let seat = Seat { user: String::new(), turn: 0, last: Instant::now() };
        let session = Arc::new(Session { pc, state: Mutex::new(state), seat: Mutex::new(seat) });
        sessions.insert(name.clone(), Arc::clone(&session));
        (name, session, true)
    }

    /// Run one request, or repeat its answer if it was already done. None: the PC has connected again meanwhile.
    fn answer(&self, session: &Session, turn: u64, ask: &Ask, from: IpAddr) -> Option<Arc<Vec<u8>>> {
        let mut state = lock(&session.state);
        if state.turn != turn {
            return None;
        }
        if let Some((_, answer)) = state.done.iter().find(|d| d.0 == ask.id) {
            return Some(Arc::clone(answer));
        }
        let result = match ask.cmd.as_str() {
            WAS_DONE => Ok(json!(state.done.iter().any(|d| Some(d.0) == ask.args.as_u64()))),
            "login" if self.too_many_wrong(from) => Err("Too many wrong passwords from this PC. Wait one minute, then try again.".into()),
            cmd => state.app.call(cmd, &ask.args).map_err(|e| e.to_string()),
        };
        if ask.cmd == "login" {
            self.count_wrong(from, result.is_ok());
        }
        let answer = Arc::new(serde_json::to_vec(&Answer { result, seen: state.app.seen() }).ok()?);
        if api::changes(&ask.cmd, &ask.args) {
            state.done.push_back((ask.id, Arc::clone(&answer)));
            if state.done.len() > KEPT {
                state.done.pop_front();
            }
        }
        let mut seat = lock(&session.seat);
        seat.user = state.app.username().to_string();
        seat.last = Instant::now();
        Some(answer)
    }

    fn too_many_wrong(&self, from: IpAddr) -> bool {
        lock(&self.wrong).get(&from).is_some_and(|(n, last)| *n >= 5 && last.elapsed() < Duration::from_secs(60))
    }

    fn count_wrong(&self, from: IpAddr, right: bool) {
        let mut wrong = lock(&self.wrong);
        wrong.retain(|_, (_, last)| last.elapsed() < Duration::from_secs(60));
        if right {
            wrong.remove(&from);
        } else {
            let w = wrong.entry(from).or_insert((0, Instant::now()));
            w.0 += 1;
        }
    }
}

/// Removes a connection from the list when it ends, however it ends.
struct Open<'a> {
    office: &'a Office,
    n: u64,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        lock(&self.office.lines).remove(&self.n);
    }
}

/// Marks the PC as away when its connection ends, unless it already has a newer one.
struct End<'a> {
    session: &'a Session,
    turn: u64,
}

impl Drop for End<'_> {
    fn drop(&mut self) {
        let mut seat = lock(&self.session.seat);
        if seat.turn == self.turn {
            seat.turn = 0;
            seat.last = Instant::now();
        }
    }
}

/// The addresses of this PC in the office network, the likeliest first, then its name.
pub fn own_addresses() -> Vec<String> {
    // Sends nothing: this only asks Windows which of its addresses leads to the network.
    let first = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr())).map(|a| a.ip());
    let name = pc_name();
    let rest = (name.as_str(), 0).to_socket_addrs().into_iter().flatten().map(|a| a.ip());
    let mut out: Vec<String> = Vec::new();
    for ip in first.into_iter().chain(rest) {
        let usable = matches!(ip, IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified());
        if usable && !out.contains(&ip.to_string()) {
            out.push(ip.to_string());
        }
    }
    out.extend((!name.is_empty()).then_some(name));
    out
}

/// Keep Windows from putting the main PC to sleep while it shares. Holds until the calling thread ends.
fn stay_awake() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }
    const CONTINUOUS: u32 = 0x8000_0000;
    const SYSTEM_REQUIRED: u32 = 1;
    // SAFETY: takes and returns a plain number.
    unsafe { SetThreadExecutionState(CONTINUOUS | SYSTEM_REQUIRED) };
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use erp_core::Db;
    use rustls::pki_types::ServerName;
    use rustls::ClientConnection;

    use super::*;
    use crate::wire::{new_key, other_side, HELLO_SIZE};

    const PASS: &str = "unit-test-pass-1";

    fn office() -> Server {
        let mut app = App::new(Db::open_in_memory().unwrap());
        app.call("setup", &json!({ "username": "boss", "password": PASS, "settings": { "company_name": "Test Co", "state_code": "36" } })).unwrap();
        Server::start(&app, &Share { on: true, listen: "127.0.0.1:0".into(), key: new_key(), pass: [1, 2, 3, 4, 5] }).unwrap()
    }
    fn plain(to: &Server) -> TcpStream {
        let tcp = TcpStream::connect(to.address).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        tcp
    }
    fn secure(to: &Server) -> StreamOwned<ClientConnection, TcpStream> {
        StreamOwned::new(ClientConnection::new(other_side(to.code.main_pc).unwrap(), ServerName::try_from("x").unwrap()).unwrap(), plain(to))
    }
    fn hello(version: &str, pass: [u8; 5]) -> Hello {
        Hello { version: version.into(), pass, pc: "TEST\u{7}<b>PC</b>".into(), session: None }
    }
    /// The main PC hangs up without an answer.
    fn hangs_up(line: &mut impl Read) -> bool {
        !matches!(line.read(&mut [0; 64]), Ok(1..))
    }

    #[test]
    fn strangers_learn_nothing_and_disturb_nobody() {
        let main = office();
        let mut silent = plain(&main);
        let start = Instant::now();
        let mut garbage = plain(&main);
        garbage.write_all(&[0xff; 5000]).unwrap();
        // A TLS alert may come back, but nothing else.
        let mut answer = Vec::new();
        let _ = garbage.read_to_end(&mut answer);
        assert!(answer.len() < 20, "{answer:?}");
        let mut huge = secure(&main);
        huge.write_all(&u32::MAX.to_be_bytes()).unwrap();
        assert!(hangs_up(&mut huge));
        let mut no_hello = secure(&main);
        send(&mut no_hello, &json!({ "id": 1, "cmd": "list_items", "args": {} })).unwrap();
        assert!(hangs_up(&mut no_hello));
        for (say, expect, wait) in [(hello(VERSION, [1, 2, 3, 4, 6]), WRONG_CODE, 1000), (hello("1.0.0", [1, 2, 3, 4, 5]), "Install the same version on both", 0)] {
            let mut line = secure(&main);
            let asked = Instant::now();
            send(&mut line, &say).unwrap();
            let Welcome::No(why) = receive(&mut line, HELLO_SIZE).unwrap() else { panic!("must be refused") };
            assert!(why.contains(expect), "{why}");
            assert!(asked.elapsed() >= Duration::from_millis(wait));
        }
        assert!(main.pcs().is_empty());
        assert!(hangs_up(&mut silent) && start.elapsed() < Duration::from_secs(14), "a silent connection is closed");
    }

    #[test]
    fn passwords_cannot_be_guessed_and_a_silent_window_is_not_forgotten() {
        let main = office();
        let mut line = secure(&main);
        send(&mut line, &hello(VERSION, [1, 2, 3, 4, 5])).unwrap();
        let Welcome::In { fresh: true, session, .. } = receive(&mut line, HELLO_SIZE).unwrap() else { panic!("must be let in") };
        let ask = |line: &mut StreamOwned<ClientConnection, TcpStream>, id: u64, cmd: &str, args: Value| -> Result<Value, String> {
            send(line, &Ask { id, cmd: cmd.into(), args }).unwrap();
            receive::<Answer>(line, 1 << 20).unwrap().result
        };
        let login = |pass: &str| json!({ "username": "boss", "password": pass });
        for n in 0..5 {
            assert!(ask(&mut line, n, "login", login("wrong")).unwrap_err().contains("Wrong"));
        }
        assert!(ask(&mut line, 9, "login", login(PASS)).unwrap_err().contains("Too many wrong passwords"));
        lock(&main.office.wrong).values_mut().for_each(|w| w.1 -= Duration::from_secs(60)); // a minute later
        ask(&mut line, 10, "login", login(PASS)).unwrap();
        assert_eq!(main.pcs(), [json!({ "pc": "TESTbPCb, 127.0.0.1", "user": "boss" })]);

        // The connection ends. The same session may carry on, also after hours, but a guessed one starts from nothing.
        drop(line);
        while !main.pcs().is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        let back = |session: &str| {
            let mut line = secure(&main);
            send(&mut line, &Hello { session: Some(session.into()), ..hello(VERSION, [1, 2, 3, 4, 5]) }).unwrap();
            let Welcome::In { fresh, .. } = receive(&mut line, HELLO_SIZE).unwrap() else { panic!("must be let in") };
            (fresh, ask(&mut line, 11, "list_items", json!({})).is_ok())
        };
        assert_eq!(back(&session), (false, true));
        assert_eq!(back("0000"), (true, false));
        let away = |time: Duration| {
            let seat = Arc::clone(&lock(&main.office.sessions)[&session]);
            while lock(&seat.seat).turn != 0 {
                thread::sleep(Duration::from_millis(5));
            }
            lock(&seat.seat).last = Instant::now().checked_sub(time).expect("this PC has been on for longer");
            main.office.tidy();
        };
        away(FORGET / 100);
        assert_eq!(back(&session), (false, true));
    }
}
