//! What is to be told to the user while they are away, and what was. News
//! waits here until a service has taken it, so neither a restart nor a day
//! without a network loses it or tells it twice.

use std::collections::HashSet;

use mellifer_core::Id;
use mellifer_core::ends::{ChatEnd, How};
use mellifer_core::reach::{News, Settings, Way};
use rusqlite::{OptionalExtension, params};

use crate::{Result, Store, now};

pub(crate) const TABLES: &str = r#"
    CREATE TABLE reach (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        settings TEXT NOT NULL DEFAULT '{}',
        -- What was read of the bot's messages, and the one being worked on.
        read_to INTEGER NOT NULL DEFAULT 0,
        read_at INTEGER NOT NULL DEFAULT 0,
        doing INTEGER,
        -- The last end of an answer that was looked at.
        last_end INTEGER NOT NULL DEFAULT 0
    );
    INSERT INTO reach (id) VALUES (1);
    CREATE TABLE reach_told (key TEXT PRIMARY KEY, at INTEGER NOT NULL) WITHOUT ROWID;
    CREATE TABLE reach_outbox (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        way TEXT NOT NULL,
        news TEXT NOT NULL,
        at INTEGER NOT NULL,
        trying INTEGER NOT NULL DEFAULT 0
    );
    -- What a reply to a message, or a button under it, means.
    CREATE TABLE reach_links (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        token TEXT UNIQUE,
        message INTEGER,
        chat INTEGER,
        made INTEGER,
        does TEXT NOT NULL DEFAULT '',
        at INTEGER NOT NULL
    );
    CREATE INDEX reach_links_message ON reach_links(message);
"#;

/// The most news that waits for one service; the oldest goes first.
const MAX_WAITING: i64 = 200;
/// Questions and limits that were told are remembered this long, because they
/// are asked again after a restart.
const TOLD_SECS: i64 = 14 * 86_400;
const LINK_SECS: i64 = 30 * 86_400;
const MAX_LINKS: i64 = 4000;

/// News that waits to be sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Waits {
    pub id: Id,
    pub news: News,
    pub at: i64,
    /// It was being sent when the connection or the service broke off, so it
    /// may have arrived.
    pub trying: bool,
}

/// What a reply or a button is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// `None`: a reply to the message goes to the chat.
    pub token: Option<String>,
    /// The chat, and when it was made.
    pub chat: Option<(Id, i64)>,
    /// What the button does, as the service wrote it.
    pub does: String,
}

impl Store {
    pub fn reach(&self) -> Result<Settings> {
        let t: String = self
            .conn
            .query_row("SELECT settings FROM reach", [], |r| r.get(0))?;
        Ok(serde_json::from_str(&t).unwrap_or_default())
    }

    pub fn set_reach(&self, s: &Settings) -> Result<()> {
        let t = serde_json::to_string(s).unwrap_or_else(|_| "{}".into());
        self.conn.execute("UPDATE reach SET settings=?1", [t])?;
        Ok(())
    }

    // ---- news ----

    /// How answers ended since the last [`Store::add_news`], oldest first.
    pub fn new_ends(&self) -> Result<Vec<ChatEnd>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, session_id, at, how, text, box_name FROM chat_ends \
             WHERE id > (SELECT last_end FROM reach) ORDER BY id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(ChatEnd {
                id: r.get(0)?,
                session_id: r.get(1)?,
                at: r.get(2)?,
                how: How::parse(&r.get::<_, String>(3)?),
                text: r.get(4)?,
                box_name: r.get(5)?,
                ..Default::default()
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn seen_end(&self, chat: Id) -> Result<Id> {
        let r = self
            .conn
            .query_row("SELECT seen_end FROM sessions WHERE id=?1", [chat], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(r.unwrap_or(0))
    }

    /// Everything that is so already is no news: it was just switched on.
    pub fn begin_reach(&self, now_true: &[String]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE reach SET last_end=(SELECT COALESCE(MAX(id), 0) FROM chat_ends)",
            [],
        )?;
        tx.execute("DELETE FROM reach_told", [])?;
        for k in now_true {
            tx.execute(
                "INSERT OR IGNORE INTO reach_told (key, at) VALUES (?1, ?2)",
                params![k, now()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Put what is new among `all` into the outbox of each of `ways`, in one
    /// step with remembering it. `last_end` is the last end that was looked
    /// at. Of what is remembered as `goal:…`, only what is in `goals` stays:
    /// one that stops again is news again.
    pub fn add_news(
        &self,
        all: &[News],
        ways: &[Way],
        last_end: Id,
        goals: Option<&HashSet<String>>,
    ) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        if last_end > 0 {
            tx.execute(
                "UPDATE reach SET last_end=MAX(last_end, ?1)",
                params![last_end],
            )?;
        }
        if let Some(goals) = goals {
            let mut st = tx.prepare_cached("SELECT key FROM reach_told WHERE key LIKE 'goal:%'")?;
            let old: Vec<String> = st
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for k in old.iter().filter(|k| !goals.contains(*k)) {
                tx.execute("DELETE FROM reach_told WHERE key=?1", [k])?;
            }
        }
        let mut added = false;
        for n in all {
            let new = tx.execute(
                "INSERT OR IGNORE INTO reach_told (key, at) VALUES (?1, ?2)",
                params![n.key, now()],
            )?;
            if new == 0 {
                continue;
            }
            added = true;
            let text = serde_json::to_string(n).unwrap_or_default();
            for w in ways {
                tx.execute(
                    "INSERT INTO reach_outbox (way, news, at) VALUES (?1, ?2, ?3)",
                    params![w.as_str(), text, now()],
                )?;
            }
        }
        if added {
            for w in ways {
                tx.execute(
                    "DELETE FROM reach_outbox WHERE way=?1 AND id NOT IN \
                     (SELECT id FROM reach_outbox WHERE way=?1 ORDER BY id DESC LIMIT ?2)",
                    params![w.as_str(), MAX_WAITING],
                )?;
            }
            tx.execute(
                "DELETE FROM reach_told WHERE at < ?1 AND key NOT LIKE 'goal:%'",
                [now() - TOLD_SECS],
            )?;
        }
        tx.commit()?;
        Ok(added)
    }

    pub fn was_told(&self, key: &str) -> Result<bool> {
        let r = self
            .conn
            .query_row("SELECT 1 FROM reach_told WHERE key=?1", [key], |_| Ok(()))
            .optional()?;
        Ok(r.is_some())
    }

    pub fn outbox(&self, w: Way) -> Result<Vec<Waits>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, news, at, trying FROM reach_outbox WHERE way=?1 ORDER BY id",
        )?;
        let rows = st.query_map([w.as_str()], |r| {
            Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?, r.get(3)?))
        })?;
        let rows: Vec<(Id, String, i64, bool)> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, news, at, trying)| {
                let news = serde_json::from_str(&news).ok()?;
                Some(Waits {
                    id,
                    news,
                    at,
                    trying,
                })
            })
            .collect())
    }

    pub fn try_news(&self, ids: &[Id], trying: bool) -> Result<()> {
        for id in ids {
            self.conn.execute(
                "UPDATE reach_outbox SET trying=?2 WHERE id=?1",
                params![id, trying],
            )?;
        }
        Ok(())
    }

    /// It was sent. With `forget` it wasn't, because it is no longer so: should
    /// it be so again, that is news.
    pub fn end_news(&self, all: &[&Waits], forget: bool) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for w in all {
            tx.execute("DELETE FROM reach_outbox WHERE id=?1", [w.id])?;
            if forget {
                tx.execute("DELETE FROM reach_told WHERE key=?1", [&w.news.key])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ---- what comes back ----

    /// The number of the bot's next message. Telegram counts on for a week
    /// without one and then begins anywhere, so an old number says nothing.
    pub fn reach_read_to(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT CASE WHEN read_at < ?1 THEN 0 ELSE read_to END FROM reach",
            [now() - 6 * 86_400],
            |r| r.get(0),
        )?)
    }

    /// Before message `update` is acted on: it is never acted on again.
    pub fn begin_update(&self, update: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE reach SET read_to=?1, doing=?2, read_at=?3",
            params![update + 1, update, now()],
        )?;
        Ok(())
    }

    /// True if the one before was broken off.
    pub fn end_update(&self) -> Result<bool> {
        let n = self
            .conn
            .execute("UPDATE reach SET doing=NULL WHERE doing IS NOT NULL", [])?;
        Ok(n > 0)
    }

    /// Links of a message that is about to be sent. They work once
    /// [`Store::links_sent`] says which message it became.
    pub fn add_links(&self, all: &[Link]) -> Result<Vec<Id>> {
        let tx = self.conn.unchecked_transaction()?;
        let mut ids = Vec::new();
        for l in all {
            tx.execute(
                "INSERT INTO reach_links (token, chat, made, does, at) VALUES (?1,?2,?3,?4,?5)",
                params![
                    l.token,
                    l.chat.map(|c| c.0),
                    l.chat.map(|c| c.1),
                    l.does,
                    now()
                ],
            )?;
            ids.push(tx.last_insert_rowid());
        }
        tx.execute(
            "DELETE FROM reach_links WHERE at < ?1 OR id <= \
             (SELECT COALESCE(MAX(id), 0) FROM reach_links) - ?2",
            params![now() - LINK_SECS, MAX_LINKS],
        )?;
        tx.commit()?;
        Ok(ids)
    }

    pub fn links_sent(&self, ids: &[Id], message: i64) -> Result<()> {
        for id in ids {
            self.conn.execute(
                "UPDATE reach_links SET message=?2 WHERE id=?1",
                params![id, message],
            )?;
        }
        Ok(())
    }

    /// What the button `token` under `message` is for, and since when.
    pub fn button(&self, token: &str, message: i64) -> Result<Option<(Link, i64)>> {
        self.link("token=?1 AND message=?2", params![token, message])
    }

    /// The chat that a reply to `message` goes to.
    pub fn reply_to(&self, message: i64) -> Result<Option<(Id, i64)>> {
        let l = self.link("token IS NULL AND message=?1", params![message])?;
        Ok(l.and_then(|(l, _)| l.chat))
    }

    fn link(&self, which: &str, p: impl rusqlite::Params) -> Result<Option<(Link, i64)>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT token, chat, made, does, at FROM reach_links WHERE {which}"
        ))?;
        let row = st.query_row(p, |r| {
            let chat = r.get::<_, Option<Id>>(1)?;
            Ok((
                Link {
                    token: r.get(0)?,
                    chat: chat.zip(r.get(2)?),
                    does: r.get(3)?,
                },
                r.get(4)?,
            ))
        });
        Ok(row.optional()?)
    }

    /// The buttons under `message` have done what they are for.
    pub fn use_buttons(&self, message: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM reach_links WHERE message=?1 AND token IS NOT NULL",
            [message],
        )?;
        Ok(())
    }

    /// Nothing more goes this way and nothing that came from it counts.
    pub fn cut_off(&self, w: Way, s: &Settings) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let t = serde_json::to_string(s).unwrap_or_else(|_| "{}".into());
        tx.execute("UPDATE reach SET settings=?1", [t])?;
        tx.execute("DELETE FROM reach_outbox WHERE way=?1", [w.as_str()])?;
        if w == Way::Telegram {
            tx.execute("DELETE FROM reach_links", [])?;
            tx.execute("UPDATE reach SET read_to=0, doing=NULL", [])?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::reach::What;

    fn news(key: &str) -> News {
        serde_json::from_value(serde_json::json!({"key": key, "what": What::Done, "place": "p"}))
            .unwrap()
    }

    fn keys(s: &Store, w: Way) -> Vec<String> {
        s.outbox(w)
            .unwrap()
            .into_iter()
            .map(|w| w.news.key)
            .collect()
    }

    #[test]
    fn news_is_told_once_whoever_asks() {
        let s = Store::open_in_memory().unwrap();
        s.begin_reach(&["old".into()]).unwrap();
        let both = [Way::Telegram, Way::Ntfy];
        let all = [news("old"), news("a")];
        assert!(s.add_news(&all, &both, 0, None).unwrap());
        assert!(!s.add_news(&all, &both, 0, None).unwrap());
        assert_eq!(keys(&s, Way::Telegram), ["a"]);
        assert_eq!(keys(&s, Way::Ntfy), ["a"]);
        let w = s.outbox(Way::Ntfy).unwrap().remove(0);
        s.try_news(&[w.id], true).unwrap();
        assert!(s.outbox(Way::Ntfy).unwrap()[0].trying);
        s.end_news(&[&w], false).unwrap();
        assert!(keys(&s, Way::Ntfy).is_empty());
        assert_eq!(keys(&s, Way::Telegram), ["a"]);
        assert!(!s.add_news(&all, &both, 0, None).unwrap(), "it was told");
        s.end_news(&[&w], true).unwrap();
        assert!(s.add_news(&all, &both, 0, None).unwrap(), "it wasn't");
    }

    #[test]
    fn a_goal_that_stops_again_is_news_again() {
        let s = Store::open_in_memory().unwrap();
        let one = HashSet::from(["goal:1".to_string()]);
        let on = [Way::Ntfy];
        assert!(s.add_news(&[news("goal:1")], &on, 0, Some(&one)).unwrap());
        assert!(!s.add_news(&[news("goal:1")], &on, 0, Some(&one)).unwrap());
        s.add_news(&[], &on, 0, Some(&HashSet::new())).unwrap();
        assert!(s.add_news(&[news("goal:1")], &on, 0, Some(&one)).unwrap());
    }

    #[test]
    fn a_long_time_without_a_network_keeps_the_newest() {
        let s = Store::open_in_memory().unwrap();
        for i in 0..MAX_WAITING + 50 {
            s.add_news(&[news(&format!("k{i}"))], &[Way::Ntfy], 0, None)
                .unwrap();
        }
        let k = keys(&s, Way::Ntfy);
        assert_eq!((k.len() as i64, k[0].as_str()), (MAX_WAITING, "k50"));
    }

    #[test]
    fn a_button_works_under_its_own_message_and_not_before_it_was_sent() {
        let s = Store::open_in_memory().unwrap();
        let link = |token: Option<&str>| Link {
            token: token.map(str::to_string),
            chat: Some((7, 70)),
            does: "x".into(),
        };
        let ids = s.add_links(&[link(None), link(Some("t"))]).unwrap();
        assert_eq!(s.button("t", 5).unwrap(), None);
        s.links_sent(&ids, 5).unwrap();
        assert_eq!(s.button("t", 5).unwrap().unwrap().0, link(Some("t")));
        assert_eq!(s.button("t", 6).unwrap(), None);
        assert_eq!(s.reply_to(5).unwrap(), Some((7, 70)));
        s.use_buttons(5).unwrap();
        assert_eq!(s.button("t", 5).unwrap(), None);
        assert_eq!(s.reply_to(5).unwrap(), Some((7, 70)));
        s.cut_off(Way::Telegram, &Settings::default()).unwrap();
        assert_eq!(s.reply_to(5).unwrap(), None);
    }
}
