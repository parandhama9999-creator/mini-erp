//! An office of several PCs with one set of data, where cables break at the worst moments.
//! Everything stays on this PC's internal address, 127.0.0.1.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use erp_net::{Desk, Fault};
use serde_json::{json, Value};

const PASS: &str = "unit-test-pass-1";

/// One PC. The window closes before its folder is deleted.
struct Pc {
    desk: Desk,
    dir: Folder,
}
struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Pc {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("mini-erp-office-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        Pc { desk: Desk::new(dir.clone()), dir: Folder(dir) }
    }
    /// Close Mini ERP and start it again.
    fn restart(&mut self) {
        self.desk = Desk::new(self.dir.0.clone());
    }
    fn ask(&self, cmd: &str, args: Value) -> Value {
        self.desk.call(cmd, &args).unwrap_or_else(|f| panic!("{cmd} {args}: {f:?}")).value
    }
    /// The reason why a call was refused.
    fn refused(&self, cmd: &str, args: Value) -> String {
        match self.desk.call(cmd, &args) {
            Err(Fault::Said(why)) => why,
            Err(Fault::Check { check }) => check.into(),
            other => panic!("{cmd} should be refused, but: {other:?}"),
        }
    }
    /// The message when the main PC cannot be reached.
    fn lost(&self, cmd: &str, args: Value) -> String {
        match self.desk.call(cmd, &args) {
            Err(Fault::Lost { lost, saving }) => format!("{lost} {saving}").trim().to_string(),
            other => panic!("{cmd} should lose the connection, but: {other:?}"),
        }
    }
    fn sign_in(&self, name: &str) {
        self.ask("login", json!({ "username": name, "password": PASS }));
    }
    fn customers(&self, search: &str) -> usize {
        self.ask("list_parties", json!({ "kind": "C", "search": search })).as_array().unwrap().len()
    }
}

fn customer(code: &str) -> Value {
    json!({ "party": { "kind": "C", "code": code, "name": code, "credit_days": 30 } })
}

/// The main PC with sample data and some more administrators, sharing at an address that stays the same.
fn main_pc(users: &[&str]) -> (Pc, String, String) {
    let pc = Pc::new();
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let share = json!({ "share": { "on": false, "listen": free.to_string(), "key": [], "pass": [0, 0, 0, 0, 0] } });
    std::fs::write(pc.dir.0.join("network.json"), share.to_string()).unwrap();
    pc.ask("setup", json!({ "username": "boss", "password": PASS, "sample": true, "settings": { "company_name": "Test Co", "state_code": "36" } }));
    for name in users {
        pc.ask("save_user", json!({ "id": 0, "username": name, "role": "Admin", "active": true, "password": PASS }));
    }
    let s = pc.ask("share", json!({ "on": true }));
    assert_eq!((&s["on"], &s["trouble"]), (&json!(true), &json!("")));
    (pc, s["addresses"][0].as_str().unwrap().into(), s["code"].as_str().unwrap().into())
}
fn connected(address: &str, code: &str) -> Pc {
    let pc = Pc::new();
    pc.ask("connect", json!({ "address": address, "code": code }));
    pc
}

/// A cable to the main PC that can be cut at a chosen moment.
struct Cable {
    address: String,
    state: Arc<Mutex<State>>,
}
#[derive(Default)]
struct State {
    /// Cut when the next bytes travel to (true) or from (false) the main PC. These bytes are lost.
    cut: Option<bool>,
    /// After the cut it stays broken until this is cleared.
    out: bool,
    /// Cut again and again, each time after so many pieces of data.
    every: Option<u32>,
    pieces: u32,
    /// The main PC lost its power: no answer, no goodbye, and no new connections.
    dead: bool,
    /// Hold the next answer back for so long.
    slow: Option<Duration>,
}

impl Cable {
    fn to(main: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (address, state, main) = (listener.local_addr().unwrap().to_string(), Arc::new(Mutex::new(State::default())), main.to_string());
        listener.set_nonblocking(true).unwrap();
        thread::spawn({
            let state = Arc::clone(&state);
            move || loop {
                let (out, dead) = { let s = state.lock().unwrap(); (s.out && s.cut.is_none(), s.dead) };
                if dead {
                    return; // closes the listener
                }
                let Ok((pc, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                };
                pc.set_nonblocking(false).unwrap();
                if let (false, Ok(main)) = (out, TcpStream::connect(&main)) {
                    for (from, to, towards_main) in [(pc.try_clone().unwrap(), main.try_clone().unwrap(), true), (main, pc, false)] {
                        let state = Arc::clone(&state);
                        thread::spawn(move || pump(from, to, towards_main, &state));
                    }
                }
            }
        });
        Cable { address, state }
    }
    fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
    }
}
fn pump(mut from: TcpStream, mut to: TcpStream, towards_main: bool, state: &Mutex<State>) {
    let mut buf = [0; 1 << 16];
    while let Ok(n @ 1..) = from.read(&mut buf) {
        let (cut, slow, dead) = {
            let mut s = state.lock().unwrap();
            s.pieces += 1;
            let cut = s.cut == Some(towards_main) || s.every.is_some_and(|e| s.pieces.is_multiple_of(e));
            if cut {
                s.cut = None;
            }
            (cut, if towards_main { None } else { s.slow.take() }, s.dead)
        };
        if dead {
            thread::sleep(Duration::from_secs(60));
        }
        thread::sleep(slow.unwrap_or_default());
        if cut || to.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    let _ = (from.shutdown(Shutdown::Both), to.shutdown(Shutdown::Both));
}

#[test]
fn another_pc_works_with_the_same_data() {
    let (main, address, code) = main_pc(&["asha"]);
    let pc = connected(&address, &code.to_lowercase().replace('-', " "));
    assert_eq!(pc.ask("network", json!({}))["there"], true);
    assert_eq!(pc.refused("list_items", json!({})), "Please sign in.");
    let me = pc.ask("me", json!({}));
    assert_eq!((&me["company"], &me["user"], &me["setup"]), (&json!("Test Co"), &Value::Null, &json!(false)));
    pc.sign_in("asha");
    assert_eq!(pc.ask("me", json!({}))["user"]["username"], "asha");
    pc.ask("save_party", customer("FROM-PC-2"));
    main.ask("save_party", customer("FROM-MAIN"));
    assert_eq!((main.customers("FROM-"), pc.customers("FROM-")), (2, 2));

    // What someone else has changed since is not overwritten, and the refusal says who it was.
    let shown = pc.desk.call("list_parties", &json!({ "kind": "C", "search": "FROM-MAIN" })).unwrap();
    main.ask("save_party", json!({ "party": shown.value[0], "seen": shown.seen }));
    let mut mine = shown.value[0].clone();
    mine["phone"] = json!("12345");
    pc.ask("save_party", json!({ "party": mine, "seen": shown.seen })); // saving without a change is no change
    let why = main.refused("save_party", json!({ "party": shown.value[0], "seen": shown.seen }));
    assert!(why.contains("asha changed this at"), "{why}");

    // The main PC shows who is connected, and that is only for its own administrator.
    let pcs = main.ask("share_status", json!({}))["pcs"].clone();
    assert_eq!((pcs.as_array().unwrap().len(), &pcs[0]["user"]), (1, &json!("asha")), "{pcs}");
    assert_eq!(json!(main.desk.others()), pcs);
    for cmd in ["share", "share_status", "setup"] {
        assert!(pc.refused(cmd, json!({ "on": false })).contains("on the main PC itself"));
    }
    // The other PC's own folder got no copy of the data.
    assert!(!pc.dir.0.join("erp.db").exists());

    // Going back to its own data signs out on the main PC. Coming back needs no code, but a new sign-in.
    pc.ask("disconnect", json!({}));
    assert_eq!(pc.ask("me", json!({}))["setup"], true, "its own data, still empty");
    let known = pc.ask("network", json!({}));
    assert_eq!((&known["there"], &known["main"]), (&json!(false), &json!(address)));
    pc.ask("connect", json!({ "address": address, "code": "" }));
    assert_eq!(pc.refused("list_items", json!({})), "Please sign in.");
}

#[test]
fn many_pcs_work_at_once_over_bad_cables() {
    const PCS: usize = 6;
    const EACH: usize = 12;
    let names: Vec<String> = (0..PCS).map(|n| format!("pc{n}")).collect();
    let (main, address, code) = main_pc(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let find = |kind: &str| (main.ask("list_parties", json!({ "kind": kind }))[0]["id"].clone(), main.ask("list_items", json!({ "search": "FG-RIV" }))[0]["id"].clone());
    let (customer, item) = find("C");
    let before = main.ask("list_orders", json!({ "kind": "SO" })).as_array().unwrap().len();
    let tries = AtomicU32::new(0);
    let work = |pc: &Pc, name: &str| {
        // Press the button until it works, as a person would.
        let press = |cmd: &str, args: Value| {
            let end = Instant::now() + Duration::from_secs(40);
            loop {
                match pc.desk.call(cmd, &args) {
                    Ok(_) => return,
                    Err(Fault::Lost { .. }) if Instant::now() < end => {
                        tries.fetch_add(1, Ordering::Relaxed);
                        thread::sleep(Duration::from_millis(100));
                    }
                    Err(e) => panic!("{name}, {cmd}: {e:?}"),
                }
            }
        };
        for n in 0..EACH {
            press("save_order", json!({ "order": { "id": 0, "kind": "SO", "party_id": customer, "party_ref": format!("{name}/{n}/"), "lines": [{ "item_id": item, "qty": "5", "rate": "2" }] } }));
            press("save_journal", json!({ "narration": format!("{name}/{n}/"), "lines": [{ "account_id": 5300, "debit": "7", "credit": "0" }, { "account_id": 1010, "debit": "0", "credit": "7" }] }));
        }
    };
    thread::scope(|s| {
        for (n, name) in names.iter().enumerate() {
            let (address, code, work) = (&address, &code, &work);
            s.spawn(move || {
                let cable = Cable::to(address);
                let pc = connected(&cable.address, code);
                pc.sign_in(name);
                cable.set(|s| s.every = Some(17 + n as u32));
                work(&pc, name);
                assert!(cable.state.lock().unwrap().pieces > 40, "the cable was in use");
            });
        }
        s.spawn(|| work(&main, "boss"));
    });
    let orders = main.ask("list_orders", json!({ "kind": "SO" }));
    let orders = orders.as_array().unwrap();
    assert_eq!(orders.len() - before, (PCS + 1) * EACH, "each order exactly once, {} calls had to be repeated by hand", tries.load(Ordering::Relaxed));
    let mut by_number = BTreeMap::new();
    for o in orders {
        let no = o["doc_no"].as_str().unwrap();
        let n: u32 = no.rsplit(['-', '/']).next().unwrap().parse().unwrap();
        assert!(by_number.insert(n, (no, o["party_ref"].as_str().unwrap_or(""))).is_none(), "{no} was given twice");
    }
    let (first, last) = (*by_number.keys().next().unwrap(), *by_number.keys().last().unwrap());
    assert_eq!((last - first + 1) as usize, orders.len(), "no gaps in the numbers");
    let refs: std::collections::BTreeSet<_> = by_number.values().map(|v| v.1).filter(|r| !r.is_empty()).collect();
    assert!(refs.len() >= (PCS + 1) * EACH, "no order twice under two numbers");

    // The edit log names the right person for each order.
    let log = main.ask("report", json!({ "id": "edit_log" }));
    let mut checked = 0;
    for (no, party_ref) in by_number.values().filter(|v| v.1.contains('/')) {
        let row = log["rows"].as_array().unwrap().iter().find(|r| r["record"] == *no).unwrap_or_else(|| panic!("{no} is not in the edit log"));
        assert_eq!(row["username"], party_ref.split('/').next().unwrap(), "{no}");
        checked += 1;
    }
    assert_eq!(checked, (PCS + 1) * EACH);
    assert_eq!(main.ask("check_books", json!({})), json!([]));
}

#[test]
fn a_save_is_neither_lost_nor_done_twice() {
    let (main, address, code) = main_pc(&["asha"]);
    let cable = Cable::to(&address);
    let pc = connected(&cable.address, &code);
    pc.sign_in("asha");

    // The cable breaks for a moment, before the main PC gets the request or before its answer arrives.
    for (n, side) in [(1, true), (2, false)] {
        cable.set(|s| s.cut = Some(side));
        pc.ask("save_party", customer(&format!("SHORT-{n}")));
        assert!(cable.state.lock().unwrap().cut.is_none(), "the cable did break");
    }
    assert_eq!(main.customers("SHORT-"), 2);

    // It stays broken. The user keeps the dialog open and presses Save again later.
    for (n, side) in [(1, true), (2, false)] {
        let args = customer(&format!("LONG-{n}"));
        cable.set(|s| (s.cut, s.out) = (Some(side), true));
        let why = pc.lost("save_party", args.clone());
        assert!(why.contains("It will not be saved twice"), "{why}");
        assert_eq!(main.customers(&format!("LONG-{n}")), n - 1, "only the second one reached the main PC");
        let why = pc.lost("list_items", json!({}));
        assert!(why.starts_with("Cannot reach the main PC"), "{why}");
        thread::sleep(Duration::from_millis(1100));
        cable.set(|s| s.out = false);
        pc.ask("save_party", args);
        assert_eq!(main.customers(&format!("LONG-{n}")), 1);
    }

    // The same, but the user changes something before pressing Save again.
    let save = |code: &str| pc.desk.call("save_party", &customer(code));
    cable.set(|s| (s.cut, s.out) = (Some(false), true));
    assert!(matches!(save("DOUBT-1"), Err(Fault::Lost { .. })));
    thread::sleep(Duration::from_millis(1100));
    cable.set(|s| s.out = false);
    let why = pc.refused("save_party", customer("DOUBT-2"));
    assert!(why.contains("Your earlier try was saved after all"), "{why}");
    pc.ask("save_party", customer("DOUBT-3")); // told once, then work goes on
    cable.set(|s| (s.cut, s.out) = (Some(true), true));
    assert!(matches!(save("DOUBT-4"), Err(Fault::Lost { .. })));
    thread::sleep(Duration::from_millis(1100));
    cable.set(|s| s.out = false);
    pc.ask("save_party", customer("DOUBT-5")); // the earlier try never arrived, so there is nothing to tell
    let codes: Vec<_> = main.ask("list_parties", json!({ "kind": "C", "search": "DOUBT-" })).as_array().unwrap().iter().map(|p| p["code"].as_str().unwrap().to_string()).collect();
    assert_eq!(codes, ["DOUBT-1", "DOUBT-3", "DOUBT-5"]);

    // Nothing was sent at all.
    cable.set(|s| s.out = true);
    cable.set(|s| s.cut = Some(true));
    pc.lost("list_items", json!({}));
    thread::sleep(Duration::from_millis(1100));
    let why = pc.lost("save_party", customer("NEVER"));
    assert!(why.contains("Nothing was saved"), "{why}");
    assert_eq!(main.customers("NEVER"), 0);
}

#[test]
fn the_main_pc_is_started_again() {
    let (mut main, address, code) = main_pc(&["asha"]);
    let cable = Cable::to(&address);
    let mut pc = connected(&cable.address, &code);
    pc.sign_in("asha");
    pc.ask("save_party", customer("BEFORE"));

    // While nothing was being saved: sign in again and go on. Sharing starts by itself, without a sign-in on the main PC.
    main.restart();
    main.ask("me", json!({}));
    assert_eq!(pc.refused("list_items", json!({})), "Please sign in.");
    pc.sign_in("asha");
    assert_eq!(pc.customers("BEFORE"), 1);

    // In the middle of a save: the answer is lost, and the main PC no longer knows about it.
    // Then the user presses Save again, or enters something else, or only looks at a list. Each time there is one warning.
    for (n, cmd, args) in [(1, "save_party", customer("MIDDLE-1")), (2, "save_party", customer("OTHER")), (3, "list_items", json!({}))] {
        cable.set(|s| (s.cut, s.out) = (Some(false), true));
        pc.lost("save_party", customer(&format!("MIDDLE-{n}")));
        main.restart();
        main.ask("me", json!({}));
        thread::sleep(Duration::from_millis(1100));
        cable.set(|s| s.out = false);
        let why = pc.refused(cmd, args);
        assert!(why.contains("The main PC was restarted while your last change was being saved"), "{why}");
        assert_eq!(pc.refused("list_items", json!({})), "Please sign in.");
        pc.sign_in("asha");
        assert_eq!((pc.customers(&format!("MIDDLE-{n}")), pc.customers("OTHER")), (1, 0));
    }

    // The other PC is started again: it finds the main PC by itself.
    pc.restart();
    assert_eq!(pc.ask("network", json!({}))["there"], true);
    pc.sign_in("asha");
    assert_eq!(pc.customers("BEFORE"), 1);
}

#[test]
fn a_slow_answer_is_awaited_but_a_dead_pc_is_noticed() {
    let (main, address, code) = main_pc(&["asha"]);
    let cable = Cable::to(&address);
    let pc = connected(&cable.address, &code);
    pc.sign_in("asha");
    cable.set(|s| s.slow = Some(Duration::from_secs(9))); // longer than the first look whether the main PC is alive
    pc.ask("save_party", customer("SLOW"));
    assert_eq!(main.customers("SLOW"), 1);
    cable.set(|s| s.dead = true);
    let start = Instant::now();
    let why = pc.lost("list_items", json!({}));
    assert!(why.starts_with("Cannot reach the main PC"), "{why}");
    assert!(start.elapsed() < Duration::from_secs(25), "took {:?}", start.elapsed());
}

#[test]
fn only_pcs_with_the_current_code_get_in() {
    let (main, address, code) = main_pc(&["asha"]);
    let pc = connected(&address, &code);
    pc.sign_in("asha");
    let stranger = Pc::new();
    let try_code = |code: &str| stranger.refused("connect", json!({ "address": address, "code": code }));
    let swap = |at: usize| {
        let mut c: Vec<char> = code.chars().collect();
        c[at] = if c[at] == '7' { '8' } else { '7' };
        c.into_iter().collect::<String>()
    };
    assert!(try_code(&swap(0)).contains("The code does not fit"), "names another PC");
    assert!(try_code(&swap(28)).contains("The code does not fit"), "wrong secret part");
    assert!(try_code("ABC").contains("24 letters"));
    assert!(try_code("").contains("24 letters"));
    assert!(stranger.refused("connect", json!({ "address": " ", "code": code })).contains("name or address"));
    let why = stranger.refused("connect", json!({ "address": "127.0.0.1:9", "code": code }));
    assert!(why.starts_with("Cannot reach the main PC (127.0.0.1:9)") && why.contains("Admin, Sharing"), "{why}");
    assert!(stranger.refused("connect", json!({ "address": "somewhere:abc", "code": code })).contains("not a port number"));
    assert!(!stranger.dir.0.join("network.json").exists(), "a failed try changes nothing");
    assert_eq!(stranger.ask("me", json!({}))["setup"], true);

    // A new code ends all connections and locks out the old one, for good.
    let new = main.ask("share", json!({ "on": true, "new_code": true }));
    assert_ne!(new["code"], json!(code));
    assert!(pc.lost("list_items", json!({})).contains("The code does not fit"));
    pc.ask("connect", json!({ "address": address, "code": new["code"] }));
    pc.sign_in("asha");

    // Off means off, also after a restart. On again keeps the code.
    assert_eq!(main.ask("share", json!({ "on": false })), json!({ "on": false, "trouble": "" }));
    assert!(pc.lost("list_items", json!({})).starts_with("Cannot reach the main PC"));
    assert_eq!(main.ask("share", json!({ "on": true }))["code"], new["code"]);
    thread::sleep(Duration::from_millis(1100));
    pc.sign_in("asha");
}

#[test]
fn network_settings_are_never_guessed() {
    let (mut main, address, code) = main_pc(&[]);
    // A PC that shares its data cannot work with another PC's data at the same time.
    assert!(main.refused("connect", json!({ "address": address, "code": code })).contains("Turn off sharing first"));
    // Sharing is for administrators, and turning it on is recorded.
    assert!(main.ask("audit_log", json!({ "search": "share" })).to_string().contains("\"share\""));
    main.ask("save_user", json!({ "id": 0, "username": "viewer", "role": "Viewer", "active": true, "password": PASS }));
    main.sign_in("viewer");
    for cmd in ["share", "share_status"] {
        assert!(main.refused(cmd, json!({ "on": false })).contains("Your role (Viewer)"));
    }
    // The address is taken: the window still opens, and says what is wrong with sharing.
    main.restart();
    let other = TcpListener::bind(&address);
    let Ok(other) = other else { panic!("the port should be free again: {other:?}") };
    main.ask("me", json!({}));
    let trouble = main.ask("network", json!({}))["trouble"].as_str().unwrap().to_string();
    assert!(trouble.contains("already uses"), "{trouble}");
    main.sign_in("boss");
    assert_eq!(main.ask("share_status", json!({}))["trouble"], json!(trouble));
    drop(other);
    assert_eq!(main.ask("share", json!({ "on": true }))["trouble"], "");

    // Mini ERP is open twice on the main PC. When the first window closes, the second one shares, with the current code.
    let second = Desk::new(main.dir.0.clone());
    let ask = |cmd: &str| second.call(cmd, &json!({})).unwrap().value;
    assert!(ask("network")["trouble"].as_str().unwrap().contains("open twice"));
    let code = main.ask("share", json!({ "on": true, "new_code": true }))["code"].as_str().unwrap().to_string();
    let pc = connected(&address, &code);
    pc.sign_in("boss");
    ask("me");
    assert!(ask("network")["trouble"].as_str().unwrap().contains("open twice"), "the first window still shares");
    main.desk = Desk::new(main.dir.0.join("elsewhere"));
    ask("me");
    assert_eq!(ask("network")["trouble"], "");
    assert_eq!(pc.refused("list_items", json!({})), "Please sign in.");
    pc.sign_in("boss");
    assert_eq!(pc.customers("CUS"), 2, "the two sample customers");
    drop(second);
    main.restart();
    main.ask("me", json!({}));

    // Damaged settings are reported. Silently opening the empty data of this PC would look like a total loss.
    let pc = connected(&address, &code);
    let file = pc.dir.0.join("network.json");
    let good = std::fs::read(&file).unwrap();
    std::fs::write(&file, &good[..good.len() / 2]).unwrap();
    let pc = Pc { desk: Desk::new(pc.dir.0.clone()), dir: Folder(pc.dir.0.clone()) };
    let why = pc.refused("me", json!({}));
    assert!(why.contains("The network settings of this PC are damaged") && why.contains("network.json"), "{why}");
    assert!(!pc.dir.0.join("erp.db").exists());
}
