//! A real database file: restart, backup, and ledgers that cannot be rewritten.

use erp_core::api::App;
use erp_core::Db;
use serde_json::json;

#[test]
fn data_survives_restart_and_backup() {
    let dir = std::env::temp_dir().join(format!("erp-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("erp.db");
    let start = json!({ "username": "boss", "password": "unit-test-pass-1", "settings": { "company_name": "Test Co", "state_code": "36" }, "sample": true });
    let backup = {
        let mut app = App::new(Db::open(&file).unwrap());
        app.call("setup", &start).unwrap();
        let item = app.call("list_items", &json!({ "search": "RM-AL" })).unwrap()[0]["id"].clone();
        app.call("opening_stock", &json!({ "id": item, "qty": "12.5", "rate": "400", "lot": "H1" })).unwrap();
        app.call("backup", &json!({})).unwrap().as_str().unwrap().to_string()
    };
    for path in [file.to_str().unwrap(), &backup] {
        let mut app = App::new(Db::open(path).unwrap());
        assert!(app.call("list_items", &json!({})).is_err(), "a restart signs everyone out");
        app.call("login", &json!({ "username": "boss", "password": "unit-test-pass-1" })).unwrap();
        assert_eq!(app.call("list_items", &json!({ "search": "RM-AL" })).unwrap()[0]["on_hand"], "12.5");
        assert_eq!(app.call("check_books", &json!({})).unwrap(), json!([]));
    }
    // Even direct access to the file cannot quietly rewrite history.
    let raw = rusqlite::Connection::open(&file).unwrap();
    assert!(raw.execute("DELETE FROM stock_moves", []).is_err(), "the edit log needs the app's own functions");
    // Even a program that supplies those functions is refused.
    for f in ["now_local", "app_user"] {
        raw.create_scalar_function(f, 0, rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS, |_| Ok("intruder")).unwrap();
    }
    for sql in ["UPDATE stock_moves SET qty=1", "DELETE FROM stock_moves", "UPDATE voucher_lines SET amount=1", "DELETE FROM voucher_lines", "UPDATE audit_log SET username='x'", "DELETE FROM audit_log"] {
        assert!(raw.execute(sql, []).unwrap_err().to_string().contains("cannot be"), "{sql}");
    }
    drop(raw);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// When the data file does not open, the message is all a customer has to go on.
#[test]
fn a_data_file_that_does_not_open_is_explained() {
    let dir = std::env::temp_dir().join(format!("erp-bad-{}", std::process::id()));
    let file = dir.join("erp.db");
    let why = |case: &str| match Db::open_or_explain(&file) {
        Ok(_) => panic!("{case}: must not open"),
        Err(e) => e.to_string(),
    };
    let writable = |yes: bool| {
        let mut p = std::fs::metadata(&file).unwrap().permissions();
        p.set_readonly(!yes);
        std::fs::set_permissions(&file, p).unwrap();
    };
    drop(Db::open_or_explain(&file).expect("makes the folder and a new file"));
    let good = std::fs::read(&file).unwrap();

    writable(false);
    let msg = why("read-only");
    assert!(msg.contains("untick \"Read-only\"") && msg.contains(dir.to_str().unwrap()), "{msg}");
    writable(true);
    drop(Db::open_or_explain(&file).expect("opens once the cause is gone, as \"Try again\" promises"));

    let other = rusqlite::Connection::open(&file).unwrap();
    other.pragma_update(None, "journal_mode", "DELETE").unwrap(); // as in a backup copy
    other.pragma_update(None, "user_version", 99).unwrap();
    drop(other);
    let newer = std::fs::read(&file).unwrap();
    assert!(why("newer").contains("newer version"));
    assert_eq!(std::fs::read(&file).unwrap(), newer, "an older program must not touch newer data");

    for (case, bad) in [("other content", "this is not a database ".repeat(400).into_bytes()), ("cut short", good[..good.len() / 3].to_vec())] {
        std::fs::write(&file, &bad).unwrap();
        let msg = why(case);
        assert!(msg.contains("damaged") && msg.contains("\"backups\"") && msg.contains("Do not delete"), "{msg}");
        assert_eq!(std::fs::read(&file).unwrap(), bad, "the damaged file is left as it was, for recovery");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Documents carry the PC's local date, not UTC.
#[test]
fn dates_follow_the_pc_clock() {
    let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "Get-Date -Format yyyy-MM-dd"]).output().unwrap();
    let mut app = App::new(Db::open_in_memory().unwrap());
    app.call("setup", &json!({ "username": "boss", "password": "unit-test-pass-1", "settings": { "company_name": "Test Co", "state_code": "36" }, "sample": true })).unwrap();
    let r = app.call("report", &json!({ "id": "balance_sheet" })).unwrap();
    assert_eq!(r["to"], String::from_utf8(out.stdout).unwrap().trim());
}
