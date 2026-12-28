//! Which chats work in a copy of their project (see `mellifer_keep::copy`).

use mellifer_core::session::ChatCopy;
use mellifer_core::{Id, Project};
use rusqlite::params;

use crate::{Error, Result, Store};

/// JSON, so that it can grow.
pub(crate) const TABLES: &str = "ALTER TABLE sessions ADD COLUMN copy TEXT;";

/// The ports of copies, by the copy's name. While one is made, by its chat's.
pub(crate) const PORTS: &str = "CREATE TABLE copy_ports (
    port INTEGER PRIMARY KEY, copy TEXT NOT NULL);
    CREATE INDEX copy_ports_copy ON copy_ports(copy);";

/// Ports from here on are no well-known ones, no browser refuses them, and no
/// system gives them out by itself.
const FIRST: u16 = 20_100;
/// How many copies can have one.
const MANY: u16 = 980;
/// From one copy to the next: some servers take the port behind theirs too.
const STEP: u16 = 10;
/// One of them will be free.
const OFFER: usize = 4;

pub(crate) fn read(json: Option<String>) -> Option<ChatCopy> {
    serde_json::from_str(&json?).ok()
}

impl Store {
    /// Ports that nobody else gets, for the copy that is made for `key`:
    /// asked again, the same. `start` is where to begin.
    pub fn offer_ports(&self, key: &str, start: u16) -> Result<Vec<u16>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT port FROM copy_ports WHERE copy=?1 ORDER BY port")?;
        let mine = st.query_map([key], |r| r.get(0))?;
        let mine: Vec<u16> = mine.collect::<rusqlite::Result<_>>()?;
        if !mine.is_empty() {
            return Ok(mine);
        }
        let used: u32 = self
            .conn
            .query_row("SELECT count(*) FROM copy_ports", [], |r| r.get(0))?;
        if used > u32::from(MANY) * 3 / 4 {
            // One that comes back later gets another port then. Those offered
            // for a copy that isn't made yet stay.
            self.conn.execute(
                "WITH its AS (SELECT json_extract(copy, '$.id') AS name FROM sessions \
                 WHERE copy IS NOT NULL) \
                 DELETE FROM copy_ports WHERE copy NOT IN (SELECT name FROM its \
                 UNION ALL SELECT 'next-' || name FROM its \
                 UNION ALL SELECT id || '-' || created_at FROM sessions \
                 WHERE state = 'working' \
                 OR copy IS NOT NULL AND coalesce(json_extract(copy, '$.path'), '') = '')",
                [],
            )?;
        }
        let mut out = Vec::new();
        for n in 0..MANY {
            let port = FIRST + (start % MANY + n) % MANY * STEP;
            let new = self.conn.execute(
                "INSERT OR IGNORE INTO copy_ports (port, copy) VALUES (?1, ?2)",
                params![port, key],
            )?;
            out.extend((new == 1).then_some(port));
            if out.len() == OFFER {
                break;
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    /// `port`, one of those offered for `key`, belongs to `copy`. The others
    /// are free again.
    pub fn settle_port(&self, key: &str, copy: &str, port: Option<u16>) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM copy_ports WHERE copy IN (?1, ?2)",
            params![key, copy],
        )?;
        if let Some(p) = port {
            tx.execute(
                "INSERT OR REPLACE INTO copy_ports (port, copy) VALUES (?1, ?2)",
                params![p, copy],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The chat works in a copy from now on, or in the folder again. Its agent
    /// starts anew when the folder is another one: its session belongs to that.
    pub fn set_copy(&self, session: Id, copy: Option<&ChatCopy>) -> Result<()> {
        let old = self.session(session)?.copy;
        let place = |c: Option<&ChatCopy>| c.map(|c| c.path.clone()).unwrap_or_default();
        let json = copy
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Invalid(e.to_string()))?;
        self.conn.execute(
            "UPDATE sessions SET copy=?2, \
             agent_session=CASE WHEN ?3 THEN agent_session END WHERE id=?1",
            params![session, json, place(old.as_ref()) == place(copy)],
        )?;
        Ok(())
    }

    /// The chat's project, with the folder the chat itself works in: that of
    /// its copy, if it has one.
    pub fn workplace(&self, session: Id) -> Result<Project> {
        let s = self.session(session)?;
        let mut p = self.project(s.project_id)?;
        if let Some(c) = s.copy.filter(ChatCopy::is_ready) {
            p.path = c.path;
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;

    #[test]
    fn a_chat_with_a_copy_works_there() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src/web", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        s.set_agent_session(c.id, "abc").unwrap();
        let mut copy = ChatCopy {
            changes: true,
            ..ChatCopy::default()
        };
        s.set_copy(c.id, Some(&copy)).unwrap();
        // It isn't made yet.
        assert_eq!(s.workplace(c.id).unwrap().path, "/src/web");
        assert!(s.session(c.id).unwrap().agent_session.is_some());
        copy.path = "/src/copies/x".into();
        s.set_copy(c.id, Some(&copy)).unwrap();
        assert_eq!(s.workplace(c.id).unwrap().path, "/src/copies/x");
        assert_eq!(s.workplace(c.id).unwrap().id, p.id);
        assert_eq!(s.session(c.id).unwrap().copy, Some(copy));
        assert_eq!(s.session(c.id).unwrap().agent_session, None);
        s.set_copy(c.id, None).unwrap();
        assert_eq!(s.workplace(c.id).unwrap().path, "/src/web");
    }

    #[test]
    fn each_copy_has_a_port_of_its_own() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src/web", None).unwrap();
        let mut all = Vec::new();
        for n in 0..5 {
            let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
            let key = format!("{}-1", c.id);
            let port = || s.session(c.id).unwrap().port;
            let offered = s.offer_ports(&key, MANY - 6).unwrap();
            assert_eq!(offered.len(), OFFER);
            assert_eq!(s.offer_ports(&key, 3).unwrap(), offered, "asked again");
            let copy = ChatCopy {
                id: format!("copy{n}"),
                path: "/x".into(),
                ..ChatCopy::default()
            };
            s.set_copy(c.id, Some(&copy)).unwrap();
            assert_eq!(port(), None);
            s.settle_port(&key, &copy.id, Some(offered[1])).unwrap();
            assert_eq!(port(), Some(offered[1]));
            // Deleted, and back.
            s.set_copy(c.id, None).unwrap();
            assert_eq!(port(), None);
            s.set_copy(c.id, Some(&copy)).unwrap();
            all.push(port().unwrap());
        }
        let end = FIRST + (MANY - 1) * STEP;
        assert!(all.iter().all(|p| (FIRST..=end).contains(p)));
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 5);
        // One is being made, and one gets another port.
        let new = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        s.set_copy(new.id, Some(&ChatCopy::default())).unwrap();
        let making = format!("{}-{}", new.id, new.created_at);
        let offered = [&making[..], "next-copy0"].map(|k| (k, s.offer_ports(k, 1).unwrap()));
        // Used up: those of copies that nobody works in are given out again.
        for n in 0..MANY {
            let new = s.offer_ports("x", n).unwrap().pop();
            s.settle_port("x", &format!("old{n}"), new).unwrap();
        }
        assert_eq!(s.offer_ports("y", 0).unwrap().len(), OFFER);
        for (key, ports) in offered {
            assert_eq!(s.offer_ports(key, 500).unwrap(), ports, "{key}");
        }
        s.remove_session(new.id).unwrap();
        let still = s.sessions().unwrap();
        assert!(still.iter().all(|c| all.contains(&c.port.unwrap())));
    }
}
