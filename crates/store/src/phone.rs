//! Phones that may use this computer's chats, and whether they may now.

use mellifer_core::Id;
use mellifer_core::phone::Way;
use rusqlite::{OptionalExtension, params};

use crate::{Error, Result, Store, now};

/// Paired phones, and the switch: no `way` means off. A phone's token is kept
/// as a hash only.
pub(crate) const TABLES: &str = r#"
    CREATE TABLE phones (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL,
        token_hash BLOB NOT NULL UNIQUE,
        added_at INTEGER NOT NULL,
        last_seen INTEGER NOT NULL
    );
    CREATE TABLE phone_access (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        way TEXT,
        ip TEXT,
        port INTEGER
    );
"#;

/// Where each phone was paired from, and which network it was switched on in.
/// A phone from before this has neither, and has to be paired again.
pub(crate) const BOUND: &str = r#"
    ALTER TABLE phones ADD COLUMN way TEXT NOT NULL DEFAULT '';
    ALTER TABLE phones ADD COLUMN addr TEXT NOT NULL DEFAULT '';
    ALTER TABLE phone_access ADD COLUMN network TEXT NOT NULL DEFAULT '';
"#;

/// A phone that hasn't been here for this long has to be paired again.
const FORGET_SECS: i64 = 90 * 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    pub id: Id,
    pub name: String,
    pub token_hash: Vec<u8>,
    pub added_at: i64,
    pub last_seen: i64,
    /// How it was paired. Its token is good for nothing else.
    pub way: Option<Way>,
    /// Its own address when it was last here.
    pub addr: String,
}

/// Where phones were let in. The port stays when it is switched off, so an
/// icon on a home screen works again later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhoneAccess {
    /// `None`: off.
    pub way: Option<Way>,
    pub ip: String,
    pub port: Option<u16>,
    /// What tells the local network from others, where that matters.
    pub network: String,
}

impl Store {
    pub fn phone_access(&self) -> Result<PhoneAccess> {
        let row = self
            .conn
            .query_row("SELECT way, ip, port, network FROM phone_access", [], |r| {
                Ok(PhoneAccess {
                    way: r.get::<_, Option<String>>(0)?.and_then(|w| Way::parse(&w)),
                    ip: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    port: r.get(2)?,
                    network: r.get(3)?,
                })
            })
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    pub fn set_phone_access(&self, a: &PhoneAccess) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO phone_access (id, way, ip, port, network) \
             VALUES (1, ?1, ?2, ?3, ?4)",
            params![a.way.map(Way::as_str), a.ip, a.port, a.network],
        )?;
        Ok(())
    }

    pub fn add_phone(&self, name: &str, token_hash: &[u8], way: Way, addr: &str) -> Result<Id> {
        self.conn.execute(
            "INSERT INTO phones (name, token_hash, added_at, last_seen, way, addr) \
             VALUES (?1, ?2, ?3, ?3, ?4, ?5)",
            params![name, token_hash, now(), way.as_str(), addr],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// The phones that may come in, oldest first.
    pub fn phones(&self) -> Result<Vec<Phone>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, name, token_hash, added_at, last_seen, way, addr FROM phones \
             WHERE last_seen > ?1 ORDER BY id",
        )?;
        let rows = st.query_map([now() - FORGET_SECS], |r| {
            Ok(Phone {
                id: r.get(0)?,
                name: r.get(1)?,
                token_hash: r.get(2)?,
                added_at: r.get(3)?,
                last_seen: r.get(4)?,
                way: Way::parse(&r.get::<_, String>(5)?),
                addr: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn phone_seen(&self, id: Id, addr: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE phones SET last_seen=?2, addr=?3 WHERE id=?1",
            params![id, now(), addr],
        )?;
        Ok(())
    }

    pub fn remove_phone(&self, id: Id) -> Result<()> {
        match self.conn.execute("DELETE FROM phones WHERE id=?1", [id])? {
            0 => Err(Error::NotFound(format!("phone {id}"))),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_off_until_switched_on() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.phone_access().unwrap(), PhoneAccess::default());
        let on = PhoneAccess {
            way: Some(Way::Tailscale),
            ip: "100.64.0.7".into(),
            port: Some(7345),
            network: "192.168.1.1 aa:bb".into(),
        };
        s.set_phone_access(&on).unwrap();
        assert_eq!(s.phone_access().unwrap(), on);
        let off = PhoneAccess { way: None, ..on };
        s.set_phone_access(&off).unwrap();
        assert_eq!(s.phone_access().unwrap(), off);
    }

    #[test]
    fn phones_come_go_and_are_forgotten() {
        let s = Store::open_in_memory().unwrap();
        let a = s
            .add_phone("iPhone", b"one", Way::Lan, "192.168.1.7")
            .unwrap();
        let b = s
            .add_phone("iPhone", b"two", Way::Lan, "192.168.1.7")
            .unwrap();
        assert!(
            s.add_phone("twice", b"two", Way::Lan, "192.168.1.7")
                .is_err()
        );
        assert_eq!(s.phones().unwrap().len(), 2);
        s.phone_seen(a, "192.168.1.8").unwrap();
        let p = &s.phones().unwrap()[0];
        assert_eq!((p.way, p.addr.as_str()), (Some(Way::Lan), "192.168.1.8"));
        s.remove_phone(b).unwrap();
        assert!(s.remove_phone(b).is_err());
        let c = s
            .add_phone("iPhone", b"three", Way::Lan, "192.168.1.7")
            .unwrap();
        assert!(c > b, "an id is never given out again");
        s.conn
            .execute("UPDATE phones SET last_seen=5 WHERE id=?1", [a])
            .unwrap();
        let left: Vec<_> = s.phones().unwrap().iter().map(|p| p.id).collect();
        assert_eq!(left, [c]);
    }
}
