//! Users, passwords and roles.

use argon2::Argon2;
use rusqlite::params;
use serde::Serialize;
use serde_json::Value;

use crate::{friendly, optional, rows, rule, Db, Error, Result};

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub full_name: String,
    pub role: String,
    /// Changes with every new password, which ends sign-ins made with the old one.
    #[serde(skip)]
    salt: Vec<u8>,
}

/// (role, areas it may change). Admin may change everything.
pub const ROLES: &[(&str, &[&str])] = &[
    ("Admin", &[]),
    ("Sales", &["sales", "masters"]),
    ("Purchase", &["purchase", "masters"]),
    ("Stores", &["stores"]),
    ("Production", &["production"]),
    ("Quality", &["quality"]),
    ("Accounts", &["accounts", "masters"]),
    ("HR", &["hr"]),
    ("Viewer", &[]),
];

/// Areas that are private even for reading.
const PRIVATE: &[&str] = &["accounts", "hr", "admin"];

impl User {
    pub fn can(&self, area: &str, write: bool) -> bool {
        if self.role == "Admin" || area.is_empty() {
            return true;
        }
        let owns = ROLES.iter().find(|(r, _)| *r == self.role).is_some_and(|(_, a)| a.contains(&area));
        owns || (!write && !PRIVATE.contains(&area))
    }
}

/// Argon2id. Deliberately slow, so a stolen database is hard to crack.
fn hash(password: &str, salt: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![0; 32];
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|e| Error::Rule(format!("Cannot hash the password: {e}")))?;
    Ok(out)
}

impl Db {
    pub fn has_users(&self) -> Result<bool> {
        Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM users)", [], |r| r.get(0))?)
    }

    pub fn list_users(&self) -> Result<Vec<Value>> {
        rows(&self.conn, "SELECT id, username, full_name, role, CASE active WHEN 1 THEN 'Active' ELSE 'Disabled' END AS status FROM users ORDER BY username", &[])
    }

    /// Create (id 0) or change a user. A blank password keeps the current one.
    pub fn save_user(&mut self, id: i64, username: &str, full_name: &str, role: &str, active: bool, password: &str) -> Result<()> {
        let username = username.trim();
        if username.is_empty() {
            return rule("Enter a user name.");
        }
        if !ROLES.iter().any(|(r, _)| *r == role) {
            return rule("Choose a role.");
        }
        if (id == 0 || !password.is_empty()) && password.chars().count() < 8 {
            return rule("The password needs at least 8 characters.");
        }
        let salt: Vec<u8> = self.conn.query_row("SELECT randomblob(16)", [], |r| r.get(0))?;
        let tx = self.conn.transaction()?;
        let dup = format!("User {username}");
        if id == 0 {
            tx.execute(
                "INSERT INTO users (username,full_name,role,active,salt,hash) VALUES (?1,?2,?3,?4,?5,?6)",
                params![username, full_name.trim(), role, active, salt, hash(password, &salt)?],
            )
            .map_err(|e| friendly(e, &dup))?;
        } else {
            tx.execute("UPDATE users SET username=?1,full_name=?2,role=?3,active=?4 WHERE id=?5", params![username, full_name.trim(), role, active, id])
                .map_err(|e| friendly(e, &dup))?;
            if !password.is_empty() {
                tx.execute("UPDATE users SET salt=?1, hash=?2 WHERE id=?3", params![salt, hash(password, &salt)?, id])?;
            }
        }
        let admins: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE role='Admin' AND active=1", [], |r| r.get(0))?;
        if admins == 0 {
            return rule("At least one active administrator is needed.");
        }
        tx.commit()?;
        Ok(())
    }

    /// The user as they are now, or None if they were disabled or have a new password since signing in.
    pub(crate) fn still_valid(&self, u: &User) -> Result<Option<User>> {
        optional(self.conn.query_row("SELECT username, full_name, role FROM users WHERE id=?1 AND salt=?2 AND active=1", params![u.id, u.salt], |r| {
            Ok(User { id: u.id, username: r.get(0)?, full_name: r.get(1)?, role: r.get(2)?, salt: u.salt.clone() })
        }))
    }

    pub fn login(&self, username: &str, password: &str) -> Result<User> {
        let found = optional(self.conn.query_row(
            "SELECT id, username, full_name, role, salt, hash FROM users WHERE username=?1 AND active=1",
            [username.trim()],
            |r| {
                let user = User { id: r.get(0)?, username: r.get(1)?, full_name: r.get(2)?, role: r.get(3)?, salt: r.get(4)? };
                Ok((user, r.get::<_, Vec<u8>>(5)?))
            },
        ))?;
        // Hash even for unknown names, so timing does not reveal which exist.
        let (salt, want) = found.as_ref().map_or((vec![0; 16], vec![0; 32]), |f| (f.0.salt.clone(), f.1.clone()));
        let got = hash(password, &salt)?;
        let same = got.iter().zip(&want).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0;
        match found {
            Some((user, _)) if same => Ok(user),
            _ => rule("Wrong user name or password."),
        }
    }

    /// Returns the user signed in with the new password.
    pub fn change_password(&mut self, user: &User, old: &str, new: &str) -> Result<User> {
        self.login(&user.username, old).map_err(|_| Error::Rule("The current password is wrong.".into()))?;
        if new.is_empty() {
            return rule("Enter a new password.");
        }
        self.save_user(user.id, &user.username, &user.full_name, &user.role, true, new)?;
        self.login(&user.username, new)
    }

    pub(crate) fn audit(&self, username: &str, action: &str, detail: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audit_log (at,username,action,detail) VALUES (now_local(),?1,?2,?3)",
            [username, action, detail],
        )?;
        Ok(())
    }

    pub fn audit_log(&self, search: &str) -> Result<Vec<Value>> {
        let like = format!("%{search}%");
        rows(&self.conn, "SELECT id, at, username, action, detail FROM audit_log WHERE username LIKE ?1 OR action LIKE ?1 OR detail LIKE ?1 OR at LIKE ?1 ORDER BY id DESC LIMIT 500", &[&like])
    }
}
