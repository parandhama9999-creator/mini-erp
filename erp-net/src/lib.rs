//! Mini ERP on several PCs. One, the main PC, keeps the data; the others work with it over the office network.
//!
//! The window talks to a [`Desk`] and does not notice the difference. On the main PC the desk calls
//! `erp_core::api` directly. On any other PC it sends the call to the main PC and returns the answer.

mod client;
mod code;
mod server;
mod wire;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use erp_core::api::{self, App};
use erp_core::{Db, Error, VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use client::Client;
use code::Code;
use server::Server;
use wire::Answer;

/// Not used by any well-known program.
const PORT: u16 = 47860;
const WRONG_CODE: &str = "The code does not fit this main PC. Check it, or ask for the current one: it is shown on the main PC under Admin, Sharing.";
/// Asks the main PC whether it has done the change with a certain number.
const WAS_DONE: &str = "was_done";

/// A lock whose last holder panicked is still good to use: every change is one database transaction.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

#[derive(Debug, Serialize)]
pub struct Reply {
    pub value: Value,
    /// Sent back with a change to what was shown, see `erp_core::api::App::seen`.
    pub seen: i64,
}

/// Why a call failed.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Fault {
    /// The answer is no, and this is why.
    Said(String),
    /// There is no connection to the main PC, and what that means for a change that was being saved.
    Lost { lost: String, saving: &'static str },
    /// Nobody knows whether an earlier change was saved, so the user has to look. This may be the answer to any command.
    Check { check: &'static str },
}

impl From<Error> for Fault {
    fn from(e: Error) -> Self {
        Fault::Said(e.to_string())
    }
}
impl From<String> for Fault {
    fn from(why: String) -> Self {
        Fault::Said(why)
    }
}

/// Kept in `network.json` beside the data file. It holds no business data.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Network {
    /// True if this PC works with the data of `main_pc` instead of its own.
    connected: bool,
    main_pc: Option<MainPc>,
    share: Option<Share>,
}

#[derive(Serialize, Deserialize)]
struct MainPc {
    address: String,
    also: Vec<String>,
    name: String,
    code: String,
}

/// How this PC shares its own data.
#[derive(Clone, Serialize, Deserialize)]
struct Share {
    on: bool,
    listen: String,
    key: Vec<u8>,
    pass: [u8; 5],
}

enum Data {
    /// Not opened yet, or it did not open. Every call tries again, so the window can show why.
    Shut,
    Here(App),
    There(Box<Client>),
}

pub struct Desk {
    dir: PathBuf,
    data: Mutex<Data>,
    /// Why sharing does not run although it is turned on.
    sharing: Mutex<Result<Option<Server>, String>>,
}

impl Desk {
    /// `dir`: the folder for the data file and the network settings.
    pub fn new(dir: PathBuf) -> Self {
        Desk { dir, data: Mutex::new(Data::Shut), sharing: Mutex::new(Ok(None)) }
    }

    /// Answer the window. Calls wait for each other.
    pub fn call(&self, cmd: &str, args: &Value) -> Result<Reply, Fault> {
        let plain = |value| Ok(Reply { value, seen: 0 });
        let mut data = lock(&self.data);
        match cmd {
            "legal" => return plain(api::legal()),
            "connect" => {
                let text = |k: &str| args[k].as_str().unwrap_or("").trim().to_string();
                *data = Data::There(self.connect(&text("address"), &text("code"))?);
                return plain(Value::Null);
            }
            "disconnect" => {
                if let Data::There(main) = &mut *data {
                    main.leave();
                }
                self.save(&Network { connected: false, ..self.load()? })?;
                *data = Data::Shut;
                return plain(Value::Null);
            }
            _ => {}
        }
        if let Data::Shut = *data {
            *data = self.open()?;
        }
        match &mut *data {
            Data::Shut => unreachable!("opened above"),
            Data::Here(app) => {
                if matches!(cmd, "me" | "pulse") {
                    // The window asks this every few seconds. If the reason why sharing did not start is gone, it starts now.
                    let mut sharing = lock(&self.sharing);
                    if sharing.is_err() {
                        *sharing = self.begin(app);
                    }
                }
                if cmd == "network" {
                    let trouble = lock(&self.sharing).as_ref().err().cloned().unwrap_or_default();
                    let known = self.load()?.main_pc.map(|m| m.address).unwrap_or_default();
                    return plain(json!({ "there": false, "main": known, "trouble": trouble, "version": VERSION }));
                }
                let mut value = app.call(cmd, args)?;
                // The core has checked the permission and written it to the audit log.
                if cmd == "share" {
                    self.share(app, args["on"] == true, args["new_code"] == true)?;
                    value = self.status()?;
                } else if cmd == "share_status" {
                    value = self.status()?;
                }
                Ok(Reply { value, seen: app.seen() })
            }
            Data::There(main) => {
                if cmd == "network" {
                    let name = if main.name.is_empty() { &main.address } else { &main.name };
                    return plain(json!({ "there": true, "main": main.address, "name": name, "trouble": "", "version": VERSION }));
                }
                let answer = main.call(cmd, args);
                if std::mem::take(&mut main.news) {
                    let _ = self.remember(main); // only makes it easier to find the next time
                }
                let Answer { result, seen } = answer?;
                Ok(Reply { value: result?, seen })
            }
        }
    }

    /// The PCs that work with the data on this one now, and who is signed in there.
    pub fn others(&self) -> Vec<Value> {
        lock(&self.sharing).as_ref().ok().and_then(Option::as_ref).map(Server::pcs).unwrap_or_default()
    }

    fn open(&self) -> Result<Data, Fault> {
        let network = self.load()?;
        if let (true, Some(m)) = (network.connected, network.main_pc) {
            let code = Code::parse(&m.code).ok_or_else(|| self.damaged("the code is not complete"))?;
            let mut main = Client::new(&m.address, code);
            (main.also, main.name) = (m.also, m.name);
            return Ok(Data::There(main.into()));
        }
        let app = App::new(Db::open_or_explain(&self.dir.join("erp.db"))?);
        *lock(&self.sharing) = self.begin(&app);
        Ok(Data::Here(app))
    }

    /// Share the data if that is turned on. Always reads the settings again, because Mini ERP may be open twice
    /// and the code may have been replaced in the other window.
    fn begin(&self, app: &App) -> Result<Option<Server>, String> {
        self.load()?.share.filter(|s| s.on).map(|share| Server::start(app, &share)).transpose()
    }

    fn connect(&self, address: &str, code: &str) -> Result<Box<Client>, Fault> {
        if !matches!(*lock(&self.sharing), Ok(None)) {
            return Err(Fault::Said("Other PCs work with the data on this PC. Turn off sharing first, under Admin, Sharing.".into()));
        }
        if address.is_empty() {
            return Err(Fault::Said("Enter the name or address of the main PC.".into()));
        }
        let network = self.load()?;
        let code = match (code, &network.main_pc) {
            ("", Some(m)) => &m.code,
            _ => code,
        };
        let code = Code::parse(code).ok_or_else(|| Fault::Said("The code has 24 letters and digits. Check that none is missing.".into()))?;
        let mut main = Client::new(address, code);
        main.connect().map_err(|why| {
            let help = " Check the address, and that Mini ERP is open on the main PC with sharing turned on. Admin, Sharing there lists what else may be in the way.";
            if why == main.unreachable() { why + help } else { why }
        })?;
        self.remember(&main)?;
        Ok(main.into())
    }

    fn remember(&self, main: &Client) -> Result<(), String> {
        let main_pc = MainPc { address: main.address.clone(), also: main.also.clone(), name: main.name.clone(), code: main.code.to_string() };
        self.save(&Network { connected: true, main_pc: Some(main_pc), ..self.load()? })
    }

    /// Turn sharing on or off. A new code locks out every PC that has the old one.
    fn share(&self, app: &App, on: bool, new_code: bool) -> Result<(), String> {
        let mut network = self.load()?;
        let mut share = network.share.take().unwrap_or(Share { on, listen: format!("0.0.0.0:{PORT}"), key: Vec::new(), pass: [0; 5] });
        if new_code || share.key.is_empty() {
            share.key = wire::new_key();
            SystemRandom::new().fill(&mut share.pass).map_err(|_| "Windows supplied no random numbers.")?;
        }
        share.on = on;
        let mut sharing = lock(&self.sharing);
        *sharing = Ok(None); // stops it, which frees the port
        self.save(&Network { share: Some(share), ..network })?; // first, so that an old code can never come back
        *sharing = self.begin(app);
        Ok(())
    }

    /// For the Sharing screen on the main PC.
    fn status(&self) -> Result<Value, String> {
        Ok(match &*lock(&self.sharing) {
            Ok(None) => json!({ "on": false, "trouble": "" }),
            Err(why) => json!({ "on": true, "trouble": why }),
            Ok(Some(s)) => {
                let port = s.address.port();
                let mut addresses = if s.address.ip().is_unspecified() { server::own_addresses() } else { vec![s.address.ip().to_string()] };
                if port != PORT {
                    addresses.iter_mut().for_each(|a| *a = format!("{a}:{port}"));
                }
                json!({ "on": true, "trouble": "", "addresses": addresses, "code": s.code.to_string(), "pcs": s.pcs(), "version": VERSION })
            }
        })
    }

    fn file(&self) -> PathBuf {
        self.dir.join("network.json")
    }

    fn damaged(&self, why: &str) -> String {
        format!("The network settings of this PC are damaged. Delete the file shown below, start Mini ERP, and connect or share again. It holds no business data.\nFile: {}\nReason: {why}", self.file().display())
    }

    fn load(&self) -> Result<Network, String> {
        match std::fs::read(self.file()) {
            Ok(text) => serde_json::from_slice(&text).map_err(|e| self.damaged(&e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Network::default()),
            Err(e) => Err(self.damaged(&e.to_string())),
        }
    }

    fn save(&self, network: &Network) -> Result<(), String> {
        // Written under another name first, so that a power cut cannot leave half a file.
        let part = self.file().with_extension("part");
        std::fs::create_dir_all(&self.dir)
            .and_then(|()| std::fs::write(&part, serde_json::to_vec_pretty(network)?))
            .and_then(|()| std::fs::rename(&part, self.file()))
            .map_err(|e| format!("Cannot save the network settings in {}: {e}", self.dir.display()))
    }
}
