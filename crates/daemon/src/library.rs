//! Search in all chats, saved prompts, a project's settings and commands,
//! branches, one message to both agents, and export.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use mellifer_core::library::{self, ProjectCommand, ProjectSettings, Prompt};
use mellifer_core::remote::shell_quote;
use mellifer_core::said::{self, BRANCHED};
use mellifer_core::session::ChatMode;
use mellifer_core::{Id, Session, SessionKind, SessionState, found};
use mellifer_protocol::library::{
    BothParams, BranchParams, Exported, FoundChat, FoundText, Library, ProjectSettingsParams,
    SearchParams, SearchResult, method,
};
use mellifer_protocol::{ChatMessage, IdParams};
use serde_json::Value;

use crate::api::{R, ok, params};
use crate::{Daemon, Error, Result, boxes, chats, schedules};

/// Hits looked at, and shown of one chat.
const HITS: u32 = 400;
const PER_CHAT: usize = 4;
const CHATS: usize = 40;

/// The methods of `mellifer_protocol::library`. `None`: not one of them.
pub(crate) async fn handle(d: &Daemon, m: &str, p: &Value) -> Option<R> {
    answer(d, m, p.clone()).await.transpose()
}

async fn answer(
    d: &Daemon,
    m: &str,
    p: Value,
) -> std::result::Result<Option<Value>, mellifer_protocol::RpcError> {
    Ok(Some(match m {
        method::SEARCH => ok(search(d, &params::<SearchParams>(p)?.text)?)?,
        method::PROMPT_SAVE => ok(save_prompt(d, params(p)?)?)?,
        method::PROMPT_REMOVE => {
            let p: IdParams = params(p)?;
            ok(d.db(|s| s.remove_prompt(p.id))?)?
        }
        method::PROJECT_SETTINGS => {
            let p: ProjectSettingsParams = params(p)?;
            ok(save_settings(d, p.id, p.settings)?)?
        }
        method::PROJECT_COMMANDS => {
            let p: IdParams = params(p)?;
            ok(commands(d, p.id).await?)?
        }
        method::SESSION_BRANCH => {
            let p: BranchParams = params(p)?;
            ok(branch(d, p.id, p.seq)?)?
        }
        method::SESSION_BOTH => ok(both(d, params(p)?)?)?,
        method::SESSION_KEEP => {
            let p: IdParams = params(p)?;
            ok(keep(d, p.id)?)?
        }
        method::SESSION_EXPORT => {
            let p: IdParams = params(p)?;
            ok(export(d, p.id)?)?
        }
        _ => match schedules::handle(d, m, p) {
            Some(r) => r?,
            None => return Ok(None),
        },
    }))
}

pub(crate) fn view(d: &Daemon) -> Result<Library> {
    d.db(|s| {
        Ok(Library {
            prompts: s.prompts()?,
            projects: s.all_project_settings()?.into_iter().collect(),
            pairs: s.pairs()?.into_iter().collect(),
            schedules: s.schedules()?,
        })
    })
}

// ---- search ----

/// Read the chats from before there was a search, a little at a time so that
/// nothing else has to wait.
pub(crate) async fn read_old(d: Daemon) {
    loop {
        match d.db(|s| s.read_old_text(200)) {
            Ok(true) => tokio::time::sleep(Duration::from_millis(5)).await,
            Ok(false) => return,
            Err(e) => {
                eprintln!("melliferd: reading old chats for search: {e}");
                return;
            }
        }
    }
}

pub fn search(d: &Daemon, text: &str) -> Result<SearchResult> {
    let (hits, reading) = d.db(|s| Ok((s.search_chats(text, HITS)?, s.has_old_text()?)))?;
    let mut chats: Vec<FoundChat> = Vec::new();
    let mut place: BTreeMap<Id, usize> = BTreeMap::new();
    for h in hits {
        let ix = *place.entry(h.session_id).or_insert_with(|| {
            chats.push(FoundChat {
                session_id: h.session_id,
                ..Default::default()
            });
            chats.len() - 1
        });
        let c = &mut chats[ix];
        if c.hits.len() < PER_CHAT {
            c.hits.push(FoundText {
                seq: h.seq,
                at: h.at,
                mine: h.mine,
                text: h.text,
                marks: h.marks,
            });
        } else {
            c.more += 1;
        }
    }
    chats.sort_by_key(|c| std::cmp::Reverse(c.hits.iter().map(|h| h.at).max()));
    chats.truncate(CHATS);
    // Not all of them are in the sidebar.
    d.db(|s| {
        for c in &mut chats {
            if let Ok(chat) = s.session(c.session_id) {
                (c.title, c.project_id, c.kind) = (chat.title, chat.project_id, Some(chat.kind));
            }
        }
        Ok(())
    })?;
    chats.retain(|c| c.kind.is_some());
    Ok(SearchResult { chats, reading })
}

// ---- prompts and settings ----

pub fn save_prompt(d: &Daemon, mut p: Prompt) -> Result<Prompt> {
    p.name = library::slug(&p.name);
    p.text = p.text.trim().to_string();
    if p.name.is_empty() {
        return Err(Error::Invalid("Give the prompt a name.".into()));
    }
    if p.text.is_empty() {
        return Err(Error::Invalid("The prompt has no text.".into()));
    }
    d.db(|s| s.save_prompt(&p))
}

pub fn save_settings(d: &Daemon, id: Id, mut set: ProjectSettings) -> Result<ProjectSettings> {
    set.instructions = set.instructions.trim().to_string();
    set.model = set.model.filter(|m| !m.trim().is_empty());
    for c in &mut set.commands {
        c.name = c.name.trim().to_string();
        c.command = c.command.trim().to_string();
    }
    set.check().map_err(Error::Invalid)?;
    d.db(|s| s.set_project_settings(id, &set))?;
    Ok(set)
}

/// What the files in `dir` offer to run.
fn local_commands(dir: &Path) -> Vec<ProjectCommand> {
    use std::io::Read;
    let read = |f: &str| {
        let mut text = Vec::new();
        let file = std::fs::File::open(dir.join(f)).ok()?;
        file.take(found::MAX_FILE as u64)
            .read_to_end(&mut text)
            .ok()?;
        Some(String::from_utf8_lossy(&text).into_owned())
    };
    let manager = found::LOCKS.iter().find(|(f, _)| dir.join(f).is_file());
    let manager = manager.map_or("npm", |(_, m)| m);
    found::commands(read, manager)
}

/// Between the files in what a box sends. A NUL can't be in one of them.
const NEXT: &str = "\0";

pub async fn commands(d: &Daemon, project: Id) -> Result<Vec<ProjectCommand>> {
    let project = d.db(|s| s.project(project))?;
    let Some(name) = &project.box_name else {
        let dir = std::path::PathBuf::from(&project.path);
        return tokio::task::spawn_blocking(move || local_commands(&dir))
            .await
            .map_err(|e| Error::Invalid(e.to_string()));
    };
    let host = d.db(|s| s.box_named(name))?;
    let locks = found::LOCKS.map(|(f, _)| f).join(" ");
    let files = found::files().join(" ");
    let script = format!(
        "cd -- {} && for f in {locks}; do [ -f \"$f\" ] && printf '%s\\000' \"$f\"; done; \
         for f in {files}; do [ -f \"$f\" ] && {{ printf '=%s\\000' \"$f\"; \
         head -c {} \"$f\" | tr '\\000' ' '; printf '\\000'; }}; done; true",
        shell_quote(&project.path),
        found::MAX_FILE
    );
    let out = boxes::ssh_sh(d, &host, &script, Duration::from_secs(20)).await;
    if !out.ok() {
        return Err(boxes::fail_step(
            d,
            &host,
            "could not read the project's files",
            &out,
        ));
    }
    Ok(sent_commands(&out.stdout))
}

/// What the script in [`commands`] printed.
fn sent_commands(out: &str) -> Vec<ProjectCommand> {
    let mut manager = "npm";
    let mut files = BTreeMap::new();
    let mut parts = out.split(NEXT);
    while let Some(p) = parts.next() {
        if let Some(file) = p.strip_prefix('=') {
            files.insert(file, parts.next().unwrap_or(""));
        } else if manager == "npm"
            && let Some((_, m)) = found::LOCKS.iter().find(|(f, _)| *f == p)
        {
            manager = m;
        }
    }
    found::commands(|f| files.get(f).map(|t| t.to_string()), manager)
}

// ---- chats ----

/// A new chat with everything of `id` up to event `seq`. The agent is given
/// that conversation with the next message, whichever agent it is.
pub fn branch(d: &Daemon, id: Id, seq: i64) -> Result<Session> {
    let new = d.db(|s| {
        let old = s.session(id)?;
        if !old.kind.is_chat() {
            return Err(mellifer_store::Error::Invalid(
                "a terminal has no messages".into(),
            ));
        }
        let taken: Vec<String> = s.sessions()?.into_iter().map(|c| c.title).collect();
        let new = s.add_session(old.project_id, old.kind, &next_title(&old.title, &taken))?;
        s.set_session_options(new.id, old.kind, &old.options)?;
        s.set_instructions(new.id, s.instructions(id)?.as_deref())?;
        s.copy_events(id, seq, new.id)?;
        // Both work where the files are that they talk about.
        s.set_copy(new.id, old.copy.as_ref())?;
        let note = serde_json::json!({
            "type": BRANCHED,
            "from": id,
            "text": "New chat from here. The old one is unchanged. Files are as they are now, \
                     not as they were then.",
        });
        s.append_session_event(new.id, &note.to_string(), 0.0)?;
        // What came before is no news, and its changes aren't this chat's.
        s.add_chat_end(&mellifer_core::ends::ChatEnd {
            session_id: new.id,
            how: mellifer_core::ends::How::Stopped,
            ..Default::default()
        })?;
        s.see_chat(new.id, s.last_end(new.id)?)?;
        s.session(new.id)
    })?;
    d.wake();
    Ok(new)
}

/// "Slow checkout" → "Slow checkout (2)", then "(3)". One without a name gets
/// it from its first message, like any other.
fn next_title(old: &str, taken: &[String]) -> String {
    if old.is_empty() {
        return String::new();
    }
    let base = match old.rsplit_once(" (") {
        Some((b, n))
            if n.strip_suffix(')')
                .is_some_and(|n| n.parse::<u32>().is_ok()) =>
        {
            b
        }
        _ => old,
    };
    (2..)
        .map(|n| format!("{base} ({n})"))
        .find(|t| !taken.contains(t))
        .unwrap_or_default()
}

/// Ask claude and codex the same. Both only read: two agents changing one
/// folder get in each other's way.
pub fn both(d: &Daemon, p: BothParams) -> Result<Vec<Session>> {
    let mut out = Vec::new();
    for (kind, mut options) in [
        (SessionKind::Claude, p.claude),
        (SessionKind::Codex, p.codex),
    ] {
        options.mode = ChatMode::Plan;
        let first = ChatMessage::default();
        match chats::create(d, p.project_id, kind, options, first) {
            Ok(s) => out.push(s),
            Err(e) => {
                discard(d, &out);
                return Err(e);
            }
        }
    }
    d.db(|s| s.set_pair(out[0].id, Some(out[1].id)))?;
    for s in &mut out {
        // Refused at once, like a file that is gone: neither chat was begun.
        match chats::send(d, s.id, p.message.clone(), false) {
            Ok(sent) => *s = sent,
            Err(e) if s.kind == SessionKind::Claude => {
                discard(d, &out);
                return Err(e);
            }
            // Claude answers already; codex's chat says what is wrong.
            Err(e) => {
                d.db(|st| st.set_session_state(s.id, SessionState::Failed, Some(&e.to_string())))?
            }
        }
    }
    Ok(out)
}

fn discard(d: &Daemon, made: &[Session]) {
    for s in made {
        let _ = d.db(|st| st.remove_session(s.id));
    }
}

/// The user goes on with this answer, so its agent may now work on it. The
/// app deletes the other chat, with time to undo that.
pub fn keep(d: &Daemon, id: Id) -> Result<Session> {
    let s = d.db(|s| s.session(id))?;
    let mut o = s.options.clone();
    o.mode = ChatMode::Edit;
    chats::update(d, id, s.kind, o)
}

pub fn export(d: &Daemon, id: Id) -> Result<Exported> {
    let (s, project, events) = d.db(|st| {
        let s = st.session(id)?;
        let p = st.project(s.project_id)?;
        let e = st.session_events(id, 0, u32::MAX)?;
        Ok((s, p, e))
    })?;
    let agent = match s.kind {
        SessionKind::Claude => "Claude",
        SessionKind::Codex => "Codex",
        SessionKind::Terminal => return Err(Error::Invalid("a terminal has no messages".into())),
        // Also one that was removed since.
        SessionKind::Other(_) => match crate::agents::of_chat(d, s.kind) {
            Ok(a) => &a.name.clone(),
            Err(_) => s.kind.as_str(),
        },
    };
    let events: Vec<Value> = events
        .iter()
        .filter_map(|e| serde_json::from_str(&e.json).ok())
        .collect();
    let day = schedules::local(s.created_at).format("%Y-%m-%d");
    let on = project.box_name.map(|b| format!(" on {b}"));
    let about = format!(
        "{agent} in {}{}, {day}",
        project.name,
        on.unwrap_or_default()
    );
    let name = library::slug(&s.title);
    let name = if name.is_empty() { "chat" } else { &name };
    Ok(Exported {
        name: format!("{name}.md"),
        text: said::markdown(&s.title, &about, agent, &events),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_has_its_own_name() {
        let have = |t: &[&str]| t.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert_eq!(next_title("Cups", &have(&["Cups"])), "Cups (2)");
        let two = have(&["Cups", "Cups (2)"]);
        assert_eq!(next_title("Cups (2)", &two), "Cups (3)");
        assert_eq!(next_title("Cups (blue)", &two), "Cups (blue) (2)");
        assert_eq!(next_title("", &two), "");
    }

    #[test]
    fn what_a_box_sends_is_read_like_the_files_here() {
        let t = tempfile::tempdir().unwrap();
        let pkg = r#"{"scripts": {"dev": "vite"}}"#;
        std::fs::write(t.path().join("package.json"), pkg).unwrap();
        std::fs::write(t.path().join("yarn.lock"), "").unwrap();
        std::fs::write(t.path().join("Makefile"), "all:\n\tcc\n").unwrap();
        let here = local_commands(t.path());
        assert_eq!(here.len(), 2);
        assert_eq!(here[0].command, "yarn run dev");
        let there = format!("yarn.lock\0=package.json\0{pkg}\0=Makefile\0all:\n\tcc\n\0");
        assert_eq!(sent_commands(&there), here);
        assert!(sent_commands("").is_empty());
    }
}
