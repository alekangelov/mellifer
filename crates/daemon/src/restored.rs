//! The first start with a database from before an update: the user went back,
//! or the update didn't work out. What was waiting in it may have been sent
//! and done meanwhile, so nothing of it starts by itself. Each chat says what
//! had been waiting there.

use std::path::Path;

use mellifer_core::asks::NOTE;
use mellifer_protocol::RESTORED;
use mellifer_store::{Store, now};
use serde_json::{Value, json};

use crate::{Error, Result, chats, schedules};

/// Before anything else looks at the database.
/// True if it is such a start.
pub(crate) fn calm(store: &Store, home: &Path) -> Result<bool> {
    let file = home.join(RESTORED);
    // Not there, nearly always.
    let Ok(why) = std::fs::read_to_string(&file) else {
        return Ok(false);
    };
    // After an update that didn't work out it is minutes old: what the user
    // had switched on stays on.
    let fully = why != "update";
    if !fully {
        let at = now();
        for mut s in store.schedules()? {
            if s.next_at.is_some_and(|n| n <= at) {
                s.next_at = schedules::next(&s.when, at);
                store.save_schedule(&s)?;
            }
        }
    }
    let n = store.calm(fully, |held| {
        json!({"type": NOTE, "text": waited(held)}).to_string()
    })?;
    eprintln!("melliferd: the database is from before an update; {n} chats were waiting in it");
    std::fs::remove_file(&file)
        .map_err(|e| Error::Invalid(format!("couldn't delete {}: {e}", file.display())))?;
    Ok(true)
}

/// `held`: what the chat was at, as `chats.rs` writes it.
fn waited(held: &str) -> String {
    let v: Value = serde_json::from_str(held).unwrap_or_default();
    let all = v["message"]["text"].as_str().unwrap_or_default();
    let text = all.strip_prefix(chats::GO_ON).unwrap_or(all).trim();
    let first = "Mellifer went back to the version before the update, and this chat is as it \
                 was then.";
    if crate::left::is_rest(held) {
        return format!("{first} What the agent had left running isn’t shown any more.");
    }
    if text.is_empty() {
        return format!(
            "{first} An answer was cut off here. It doesn’t go on by itself: say so if you still \
             want it."
        );
    }
    let text: String = text.chars().take(4000).collect();
    format!(
        "{first} This was waiting to be sent or answered and may be done already, so it isn’t \
         sent again:\n\n{text}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_says_what_was_waiting() {
        let held = |t: &str| json!({"resume_at": 0, "message": {"text": t}}).to_string();
        let s = waited(&held(&format!("{}\n\nnow publish it", chats::GO_ON)));
        assert!(s.ends_with("again:\n\nnow publish it"), "{s}");
        assert!(waited(&held(chats::GO_ON)).contains("cut off"));
        assert!(waited("rubbish").contains("cut off"));
    }
}
