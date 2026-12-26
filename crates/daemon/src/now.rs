//! What the agents of a crew's runs do right now, for `status`.

use std::collections::BTreeMap;

use mellifer_core::Id;
use mellifer_protocol::Now;

use crate::Daemon;

/// Note what `raw`, an event of run `id`'s agent, says it does.
pub(crate) fn run(d: &Daemon, id: Id, raw: &str) {
    let Ok(v) = serde_json::from_str(raw) else {
        return;
    };
    let mut live = d.inner.live.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(l) = live.get_mut(&id) {
        l.now.see(&v);
    }
}

pub(crate) fn runs(d: &Daemon) -> BTreeMap<Id, Now> {
    let live = d.inner.live.lock().unwrap_or_else(|p| p.into_inner());
    let now = |l: &crate::LiveRun| Now {
        activity: l.now.now().clone(),
        ..Now::default()
    };
    live.iter().map(|(id, l)| (*id, now(l))).collect()
}
