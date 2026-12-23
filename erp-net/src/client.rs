//! Another PC: sends its calls to the main PC.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use erp_core::{api, VERSION};
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};
use serde_json::{json, Value};

use crate::code::Code;
use crate::wire::{is_wrong_pc, other_side, receive, send, Answer, Ask, Hello, Welcome, ANSWER_SIZE, HELLO_SIZE};
use crate::{pc_name, Fault, PORT, WAS_DONE, WRONG_CODE};

/// Time to reach the main PC. In an office network it answers within milliseconds.
const REACH: Duration = Duration::from_secs(4);
/// After this much silence, look whether the main PC is still there.
const SILENCE: Duration = Duration::from_secs(8);
/// Give up after so many looks. Nothing in Mini ERP takes that long.
const LOOKS: u32 = 30;

pub struct Client {
    /// What was typed: a name or an address, with a port if it is not the usual one.
    pub address: String,
    /// Other ways to reach the main PC, learnt from it. Its address may change when the router restarts.
    pub also: Vec<String>,
    /// The main PC's own name; blank until it is known.
    pub name: String,
    /// `name` or `also` is new and should be stored.
    pub news: bool,
    pub code: Code,
    line: Option<StreamOwned<ClientConnection, Patient>>,
    session: Option<String>,
    last_id: u64,
    /// A change whose answer never arrived, so it may or may not have been saved.
    doubt: Option<Ask>,
    failed: Option<(Instant, String)>,
}

impl Client {
    pub fn new(address: &str, code: Code) -> Self {
        Client { address: address.trim().to_string(), also: Vec::new(), name: String::new(), news: false, code, line: None, session: None, last_id: 0, doubt: None, failed: None }
    }

    /// Run one command on the main PC. A change is never done twice, even if the connection breaks in the middle.
    pub fn call(&mut self, cmd: &str, args: &Value) -> Result<Answer, Fault> {
        let changes = api::changes(cmd, args);
        let mut ask = self.request(cmd, args.clone());
        if !changes {
            return self.ask(ask, false, false);
        }
        let again = self.doubt.take_if(|d| d.cmd == cmd && d.args == *args);
        let sent = again.is_some();
        if let Some(earlier) = again {
            ask = earlier; // the same button again
        } else if let Some(earlier) = &self.doubt {
            // Something different is saved now, so first find out what became of the earlier change.
            let question = json!(earlier.id);
            let question = self.request(WAS_DONE, question);
            let answer = self.ask(question, false, false)?;
            self.doubt = None;
            if answer.result == Ok(json!(true)) {
                return Err(Fault::Said("Your earlier try was saved after all, and nothing was saved now. Close this and look in the list before you enter it again.".into()));
            }
        }
        self.ask(ask, true, sent)
    }

    /// Sign out if the main PC is within reach.
    pub fn leave(&mut self) {
        if self.line.is_some() {
            let _ = self.call("logout", &Value::Null);
        }
    }

    fn request(&mut self, cmd: &str, args: Value) -> Ask {
        self.last_id += 1;
        Ask { id: self.last_id, cmd: cmd.to_string(), args }
    }

    /// Send a request and wait for the answer. If the connection breaks, connect again and repeat it under
    /// the same number, so that the main PC knows if it has done it already. `sent`: it may have got it before.
    fn ask(&mut self, ask: Ask, changes: bool, mut sent: bool) -> Result<Answer, Fault> {
        let mut why = self.unreachable();
        for _ in 0..2 {
            if self.line.is_none() {
                match self.connect() {
                    // The main PC was restarted, so it no longer knows whether it did the change.
                    Ok(fresh) if fresh && (self.doubt.take().is_some() || (sent && changes)) => {
                        return Err(Fault::Check { check: "The main PC was restarted while your last change was being saved. Look in the list whether it is there before you enter it again." });
                    }
                    Ok(_) => {}
                    Err(e) => {
                        why = e;
                        break;
                    }
                }
            }
            let line = self.line.as_mut().expect("connected above");
            match send(line, &ask).and_then(|()| receive(line, ANSWER_SIZE)) {
                Ok(answer) => return Ok(answer),
                Err(_) => {
                    self.line = None;
                    sent = true;
                }
            }
        }
        let saving = match (changes, sent) {
            (true, true) => "The connection broke while this was being saved. Keep this open and press the button again when it is back. It will not be saved twice.",
            (true, false) => "Nothing was saved. Keep this open and try again when the connection is back.",
            _ => "",
        };
        if changes && sent {
            self.doubt = Some(ask);
        }
        Err(Fault::Lost { lost: why, saving })
    }

    pub fn unreachable(&self) -> String {
        format!("Cannot reach the main PC ({}).", if self.name.is_empty() { &self.address } else { &self.name })
    }

    /// Connect, and carry on with the session from before if there is one. True: a new session, nobody is signed in.
    pub fn connect(&mut self) -> Result<bool, String> {
        // Calls that were waiting behind a failed one fail at once instead of one after the other.
        if let Some((_, why)) = self.failed.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(1)) {
            return Err(why.clone());
        }
        let result = self.reach();
        self.failed = result.as_ref().err().map(|why| (Instant::now(), why.clone()));
        result
    }

    /// Try all known names and addresses at once and use the first that turns out to be the main PC.
    fn reach(&mut self) -> Result<bool, String> {
        let (host, port) = match self.address.rsplit_once(':') {
            Some((host, port)) => (host.trim(), port.trim().parse().map_err(|_| format!("\"{port}\" is not a port number."))?),
            None => (self.address.as_str(), PORT),
        };
        let (found, line) = mpsc::channel();
        for host in std::iter::once(host).chain(self.also.iter().map(String::as_str)) {
            let (host, found) = (host.to_string(), found.clone());
            thread::spawn(move || {
                for a in (host.as_str(), port).to_socket_addrs().into_iter().flatten().filter(SocketAddr::is_ipv4) {
                    if found.send(TcpStream::connect_timeout(&a, REACH)).is_err() {
                        return; // another address was quicker
                    }
                }
            });
        }
        drop(found);
        let mut why = self.unreachable();
        let end = Instant::now() + REACH + Duration::from_secs(2); // looking up a name that does not exist can take long
        while let Ok(tcp) = line.recv_timeout(end.saturating_duration_since(Instant::now())) {
            let Ok(tcp) = tcp else { continue };
            match self.greet(tcp) {
                Ok(Welcome::In { session, fresh, pc, also }) => {
                    self.news |= (&pc, &also) != (&self.name, &self.also);
                    (self.session, self.name, self.also) = (Some(session), pc, also);
                    return Ok(fresh);
                }
                Ok(Welcome::No(reason)) => why = reason,
                Err(e) if is_wrong_pc(&e) => why = WRONG_CODE.into(),
                Err(_) => {}
            }
            self.line = None;
        }
        Err(why)
    }

    /// Check that this is the main PC, then show the code.
    fn greet(&mut self, tcp: TcpStream) -> io::Result<Welcome> {
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(SILENCE))?;
        tcp.set_write_timeout(Some(SILENCE))?;
        let name = ServerName::try_from("mini-erp").expect("a valid name"); // required, but not sent or checked
        let tls = ClientConnection::new(other_side(self.code.main_pc).map_err(io::Error::other)?, name).map_err(io::Error::other)?;
        let mut line = StreamOwned::new(tls, Patient { tcp, welcome: false });
        // The first write waits until the main PC has proved its key, so nobody else gets to see the code.
        send(&mut line, &Hello { version: VERSION.into(), pass: self.code.pass, pc: pc_name(), session: self.session.clone() })?;
        let answer = receive(&mut line, HELLO_SIZE)?;
        line.sock.welcome = true;
        self.line = Some(line);
        Ok(answer)
    }
}

/// Waits as long as the main PC is alive, because a long report may take a while,
/// but notices within seconds when it was switched off.
struct Patient {
    tcp: TcpStream,
    welcome: bool,
}

impl Read for Patient {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        for _ in 0..LOOKS {
            match self.tcp.read(buf) {
                Err(e) if self.welcome && matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    TcpStream::connect_timeout(&self.tcp.peer_addr()?, REACH)?;
                }
                result => return result,
            }
        }
        Err(ErrorKind::TimedOut.into())
    }
}

impl Write for Patient {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}
