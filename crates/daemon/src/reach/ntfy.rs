//! ntfy: a notification on the phone, with a link to our page there. Nothing
//! comes back this way, so whoever knows the topic can read and no more.

use std::time::Duration;

use mellifer_core::reach::{Ntfy, lines};
use serde_json::json;

use super::{Carrier, Fail, Key, Sealed, Sending, http};
use crate::Result;

/// A longer one arrives as a file. In bytes.
const MAX: usize = 3500;

pub(super) struct Topic {
    http: reqwest::Client,
    to: Ntfy,
    key: Option<Key>,
}

impl Topic {
    pub fn new(to: Ntfy, key: Option<Key>) -> Result<Topic> {
        let http = http(Duration::from_secs(20))?;
        Ok(Topic { http, to, key })
    }

    async fn send(&self, l: &Sealed) -> std::result::Result<i64, Fail> {
        let l = &l.letter;
        let mut text = l.text.clone();
        if let Some(c) = &l.code {
            text = format!("{text}\n{c}");
        }
        // Cut by characters, of which some are longer than others.
        let mut max = text.chars().count();
        while text.len() > MAX {
            max = max * 9 / 10;
            text = lines(&text, max);
        }
        let text = text.trim();
        let mut body = json!({
            "topic": self.to.topic,
            "title": if text.is_empty() { "Mellifer" } else { &l.title },
            "message": if text.is_empty() { &l.title } else { text },
            "priority": if l.urgent { 4 } else { 3 },
        });
        if let Some(link) = &l.link {
            body["click"] = json!(link);
        }
        // A repeat takes the place of the first. Older servers don't know it.
        if let Some(id) = &l.id {
            body["sequence_id"] = json!(id);
        }
        let mut r = self
            .http
            .post(format!("{}/", self.to.server))
            .body(body.to_string());
        if let Some(k) = &self.key {
            r = r.bearer_auth(&k.0);
        }
        let r = r.send().await.map_err(|e| match e.is_connect() {
            true => Fail::NotSent,
            false => Fail::Unsure,
        })?;
        let wait = r.headers().get("retry-after");
        let wait = wait.and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        match r.status().as_u16() {
            200..=299 => Ok(0),
            429 => Err(Fail::Slow(Duration::from_secs(
                wait.unwrap_or(60).clamp(5, 86_400),
            ))),
            401 | 403 => Err(Fail::Refused(
                "The ntfy server doesn't let Mellifer write to this topic.".into(),
            )),
            300..=399 | 404 | 405 => Err(Fail::Refused(
                "There is no ntfy server at this address.".into(),
            )),
            n @ (400 | 413) => Err(Fail::Bad(format!(
                "The ntfy server didn't take the message (error {n})."
            ))),
            _ => Err(Fail::NotSent),
        }
    }
}

impl Carrier for Topic {
    fn send<'a>(&'a self, l: &'a Sealed) -> Sending<'a> {
        Box::pin(self.send(l))
    }

    /// ntfy.sh gives back one message every 5 seconds.
    fn pause(&self) -> Duration {
        Duration::from_secs(5)
    }
}
