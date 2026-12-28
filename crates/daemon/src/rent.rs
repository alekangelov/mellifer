//! Renting and releasing boxes on the user's own Hetzner Cloud account
//! (`box.prices`, `box.rent`, `box.release`; docs/BOXES.md).
//!
//! The API token comes from `HCLOUD_TOKEN` (in the daemon's environment) or
//! `~/.mellifer/hcloud-token` (mode 0600). It is read by `mellifer-box-hetzner` and
//! never logged, stored, returned or put in an error.
//!
//! A rent goes `renting` (Hetzner creates and boots the server; tracked in memory,
//! since the server id isn't known until Hetzner answers) → `installing` (the box
//! is in the store with its Hetzner id; cloud-init installs git, claude and codex) →
//! `ready` (`/var/lib/mellifer/ready` exists; the box is checked like `box.add`), or
//! `failed` at either step. Renting and releasing are recorded in the audit trail
//! (`audit` table) and the daemon log.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mellifer_box_hetzner::api::{CreateServer, HetznerApi, Server, ServerType, SshKey};
use mellifer_box_hetzner::fake::FakeApi;
use mellifer_box_hetzner::{Boxes, HttpApi, Offer, PublicKey, Token, cloud_init};
use mellifer_core::BoxCheck;
use mellifer_core::BoxHost;
use mellifer_core::remote::{shell_quote, validate_box_name};
use mellifer_protocol::{BoxOffer, BoxReleaseParams, BoxRentParams, BoxView};
use mellifer_store::provision;

use crate::{Daemon, Error, Result, api, boxes};

/// The error when there is no Hetzner token.
pub const NO_TOKEN: &str = "Set HCLOUD_TOKEN or ~/.mellifer/hcloud-token (0600) to rent boxes";

/// How renting talks to Hetzner and waits for a box. Tests swap in a [`FakeApi`]
/// and short waits with [`Daemon::set_rent_settings`].
#[derive(Debug, Clone)]
pub struct Settings {
    /// Use this fake project instead of the real Hetzner API (tests).
    pub fake: Option<Arc<FakeApi>>,
    /// File on the box whose existence means cloud-init finished.
    pub ready_marker: String,
    /// How often to look for the marker.
    pub ready_poll: Duration,
    /// How long to wait for the marker before calling the box failed.
    pub ready_timeout: Duration,
    /// How long Hetzner may take to boot the server, and how often to ask.
    pub boot_timeout: Duration,
    pub boot_poll: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            fake: None,
            ready_marker: cloud_init::READY_MARKER.into(),
            ready_poll: Duration::from_secs(10),
            ready_timeout: Duration::from_secs(15 * 60),
            boot_timeout: Duration::from_secs(300),
            boot_poll: Duration::from_secs(3),
        }
    }
}

/// A rent Hetzner hasn't finished (or that failed before the box got an address).
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    state: &'static str,
    error: Option<String>,
    /// Known once Hetzner created the server, even if it never came up.
    hetzner_id: Option<i64>,
    started: i64,
}

impl Daemon {
    /// Replace how renting reaches Hetzner and how long it waits (tests).
    pub fn set_rent_settings(&self, s: Settings) {
        *self.inner.rent.lock().unwrap_or_else(|p| p.into_inner()) = s;
    }
}

fn settings(d: &Daemon) -> Settings {
    d.inner.rent.lock().map(|s| s.clone()).unwrap_or_default()
}

/// The real API or the fake one, behind one type.
enum Api {
    Http(HttpApi),
    Fake(Arc<FakeApi>),
}

impl HetznerApi for Api {
    async fn server_types(&self) -> mellifer_box_hetzner::Result<Vec<ServerType>> {
        match self {
            Api::Http(a) => a.server_types().await,
            Api::Fake(a) => a.server_types().await,
        }
    }
    async fn create_server(&self, req: &CreateServer) -> mellifer_box_hetzner::Result<Server> {
        match self {
            Api::Http(a) => a.create_server(req).await,
            Api::Fake(a) => a.create_server(req).await,
        }
    }
    async fn get_server(&self, id: u64) -> mellifer_box_hetzner::Result<Server> {
        match self {
            Api::Http(a) => a.get_server(id).await,
            Api::Fake(a) => a.get_server(id).await,
        }
    }
    async fn delete_server(&self, id: u64) -> mellifer_box_hetzner::Result<()> {
        match self {
            Api::Http(a) => a.delete_server(id).await,
            Api::Fake(a) => a.delete_server(id).await,
        }
    }
    async fn list_servers(&self, sel: &str) -> mellifer_box_hetzner::Result<Vec<Server>> {
        match self {
            Api::Http(a) => a.list_servers(sel).await,
            Api::Fake(a) => a.list_servers(sel).await,
        }
    }
    async fn find_ssh_key(&self, fp: &str) -> mellifer_box_hetzner::Result<Option<SshKey>> {
        match self {
            Api::Http(a) => a.find_ssh_key(fp).await,
            Api::Fake(a) => a.find_ssh_key(fp).await,
        }
    }
    async fn create_ssh_key(
        &self,
        name: &str,
        public_key: &str,
        labels: &BTreeMap<String, String>,
    ) -> mellifer_box_hetzner::Result<SshKey> {
        match self {
            Api::Http(a) => a.create_ssh_key(name, public_key, labels).await,
            Api::Fake(a) => a.create_ssh_key(name, public_key, labels).await,
        }
    }
}

/// Errors from the Hetzner crate (which never carry the token).
fn hz(e: mellifer_box_hetzner::Error) -> Error {
    use mellifer_box_hetzner::Error as H;
    match e {
        H::NoToken(_) | H::EmptyToken(_) => Error::Invalid(NO_TOKEN.into()),
        e => Error::Invalid(e.to_string()),
    }
}

fn hetzner(d: &Daemon) -> Result<Boxes<Api>> {
    let s = settings(d);
    let api = match s.fake {
        Some(f) => Api::Fake(f),
        None => Api::Http(HttpApi::new(Token::load(&d.inner.cfg.home).map_err(hz)?).map_err(hz)?),
    };
    Ok(Boxes::new(api).with_wait(s.boot_timeout, s.boot_poll))
}

fn eur(cents: i64) -> f64 {
    cents as f64 / 100.0
}

fn offer_view(o: &Offer) -> BoxOffer {
    BoxOffer {
        server_type: o.server_type.clone(),
        description: o.description.clone(),
        cores: o.cores,
        memory_gb: o.memory_gb,
        disk_gb: o.disk_gb,
        location: o.location.clone(),
        hetzner_net_eur: eur(o.hetzner_net_cents),
        // Renting is on the user's own Hetzner account, so what they pay is
        // Hetzner's own price with VAT; the 30% markup is for a hosted reseller.
        price_eur: eur(o.hetzner_gross_cents),
    }
}

/// `confirm_price_eur` is the quote, to the cent.
fn price_matches(confirm_eur: f64, cents: i64) -> bool {
    confirm_eur.is_finite() && (confirm_eur * 100.0).round() as i64 == cents
}

/// A line in the crew-less audit trail and the daemon log. Never holds the token.
fn audit(d: &Daemon, text: &str) {
    eprintln!("melliferd: {text}");
    let _ = d.db(|s| s.add_audit(text));
}

fn pending(d: &Daemon) -> std::sync::MutexGuard<'_, BTreeMap<String, Pending>> {
    d.inner.renting.lock().unwrap_or_else(|p| p.into_inner())
}

fn pending_view(name: &str, p: &Pending) -> BoxView {
    let host = BoxHost {
        name: name.to_string(),
        destination: String::new(),
        added_at: p.started,
        check: p.error.as_ref().map(|e| BoxCheck {
            at: p.started,
            error: Some(e.clone()),
            ..Default::default()
        }),
    };
    BoxView::from_host(host, 0, vec![]).with_rental(p.hetzner_id, Some(p.state.to_string()))
}

/// Boxes being rented (or whose rent failed before they got an address).
pub(crate) fn pending_views(d: &Daemon) -> Vec<BoxView> {
    pending(d).iter().map(|(n, p)| pending_view(n, p)).collect()
}

/// `box.prices`: every server type and location, cheapest first.
pub async fn prices(d: &Daemon) -> Result<Vec<BoxOffer>> {
    let offers = hetzner(d)?.prices().await.map_err(hz)?;
    Ok(offers.iter().map(offer_view).collect())
}

/// `box.rent`: check the price the client showed, then rent in the background.
/// Returns the box in state `renting`; `box.list` shows how it goes.
pub async fn rent(d: &Daemon, p: BoxRentParams) -> Result<BoxView> {
    let name = p.name.trim().to_string();
    validate_box_name(&name).map_err(|e| Error::Invalid(e.0))?;
    mellifer_box_hetzner::validate_name(&name).map_err(hz)?;
    if d.db(|s| s.box_by_name(&name))?.is_some() {
        return Err(Error::Invalid(format!("box {name:?} already exists")));
    }
    if let Some(old) = pending(d).get(&name)
        && (old.state == provision::RENTING || old.hetzner_id.is_some())
    {
        return Err(Error::Invalid(format!(
            "box {name:?} is already being rented or still has a Hetzner server; \
             release it first: mellifer box release {name}"
        )));
    }
    // Only a public key file is ever read; fail before Hetzner is called.
    PublicKey::read(&p.pubkey_path).map_err(hz)?;
    let api = hetzner(d)?;
    let quote = api
        .quote(p.server_type.trim(), p.location.trim())
        .await
        .map_err(hz)?;
    if !price_matches(p.confirm_price_eur, quote.hetzner_gross_cents) {
        return Err(Error::Invalid(format!(
            "{} in {} is €{:.2}/month, not €{:.2}: show the current price and confirm again",
            quote.server_type,
            quote.location,
            eur(quote.hetzner_gross_cents),
            p.confirm_price_eur
        )));
    }
    let entry = Pending {
        state: provision::RENTING,
        error: None,
        hetzner_id: None,
        started: mellifer_store::now(),
    };
    {
        let mut pend = pending(d);
        if pend
            .get(&name)
            .is_some_and(|o| o.state == provision::RENTING || o.hetzner_id.is_some())
        {
            return Err(Error::Invalid(format!(
                "box {name:?} is already being rented"
            )));
        }
        pend.insert(name.clone(), entry.clone());
    }
    audit(
        d,
        &format!(
            "renting box {name}: {} in {} for €{:.2}/month with VAT (€{:.2} before VAT) \
             on the user's Hetzner account",
            quote.server_type,
            quote.location,
            eur(quote.hetzner_gross_cents),
            eur(quote.hetzner_net_cents),
        ),
    );
    let d2 = d.clone();
    let (ty, loc, key) = (
        quote.server_type.clone(),
        quote.location.clone(),
        p.pubkey_path.clone(),
    );
    let n = name.clone();
    tokio::spawn(async move { create(&d2, api, &n, &ty, &loc, &key).await });
    Ok(pending_view(&name, &entry))
}

/// Create the server, then record the box and wait for cloud-init.
async fn create(d: &Daemon, api: Boxes<Api>, name: &str, ty: &str, loc: &str, key: &Path) {
    use mellifer_box_hetzner::Error as H;
    let rented = api.rent(name, ty, loc, key).await;
    let fail = |id: Option<i64>, why: String| {
        audit(d, &format!("renting box {name} failed: {why}"));
        pending(d).insert(
            name.to_string(),
            Pending {
                state: provision::FAILED,
                error: Some(why),
                hetzner_id: id,
                started: mellifer_store::now(),
            },
        );
    };
    let b = match rented {
        Ok(b) => b,
        Err(e) => {
            let id = match &e {
                H::NotRunning { id, .. } | H::NoIpv4(id) => Some(*id as i64),
                _ => None,
            };
            return fail(id, hz(e).to_string());
        }
    };
    let id = b.id as i64;
    let Some(dest) = b.ssh_dest.clone() else {
        return fail(Some(id), format!("server {id} has no public IPv4 address"));
    };
    if let Err(e) = d.db(|s| s.add_rented_box(name, &dest, id)) {
        return fail(Some(id), format!("could not record box: {e}"));
    }
    pending(d).remove(name);
    audit(
        d,
        &format!("rented box {name}: Hetzner server {id} at {dest}; installing"),
    );
    d.wake();
    wait_ready(d, name).await;
}

fn host_key_changed(out: &boxes::Out) -> bool {
    out.stderr.contains("IDENTIFICATION HAS CHANGED")
        || out.stderr.contains("Host key verification failed")
}

/// Mark an installing box failed, with the reason in its check.
fn provision_failed(d: &Daemon, name: &str, why: String) {
    audit(d, &format!("box {name} failed to set up: {why}"));
    let _ = d.db(|s| {
        s.set_box_provision(name, provision::FAILED)?;
        s.set_box_check(
            name,
            &BoxCheck {
                at: mellifer_store::now(),
                error: Some(why.clone()),
                ..Default::default()
            },
        )
    });
}

/// Poll the box over ssh until cloud-init's ready marker exists, then check it
/// like `box.add`. Ends early if the box was released or removed meanwhile.
pub(crate) async fn wait_ready(d: &Daemon, name: &str) {
    let set = settings(d);
    let script = format!("test -f {}", shell_quote(&set.ready_marker));
    let start = tokio::time::Instant::now();
    loop {
        let Ok(Some(host)) = d.db(|s| s.box_by_name(name)) else {
            return;
        };
        let installing = d
            .db(|s| s.box_rental(name))
            .is_ok_and(|r| r.provision.as_deref() == Some(provision::INSTALLING));
        if !installing {
            return;
        }
        let out = boxes::ssh_sh_first_contact(d, &host, &script, Duration::from_secs(30)).await;
        if out.ok() {
            let _ = d.db(|s| s.set_box_provision(name, provision::READY));
            audit(d, &format!("box {name} is ready at {}", host.destination));
            let _ = boxes::check(d, name).await;
            d.wake();
            return;
        }
        if host_key_changed(&out) {
            let ip = host.destination.rsplit('@').next().unwrap_or("");
            return provision_failed(
                d,
                name,
                format!(
                    "the host key of {} doesn't match the one in your known_hosts (Hetzner \
                     reuses addresses). If you trust this new box: ssh-keygen -R {ip}, then \
                     ssh {} once, then: mellifer box check {name}",
                    host.destination, host.destination
                ),
            );
        }
        if start.elapsed() >= set.ready_timeout {
            return provision_failed(
                d,
                name,
                format!(
                    "not ready after {} min ({}); see /var/log/mellifer-setup.log on the box, \
                     or release it: mellifer box release {name}",
                    set.ready_timeout.as_secs() / 60,
                    out.why()
                ),
            );
        }
        tokio::time::sleep(set.ready_poll).await;
    }
}

/// After a daemon restart: keep waiting for boxes that were installing.
pub fn resume(d: &Daemon) {
    let Ok(rentals) = d.db(|s| s.box_rentals()) else {
        return;
    };
    for (name, r) in rentals {
        if r.provision.as_deref() == Some(provision::INSTALLING) {
            let d2 = d.clone();
            tokio::spawn(async move { wait_ready(&d2, &name).await });
        }
    }
}

/// Delete the Hetzner server; a server that is already gone is fine.
async fn delete_server(d: &Daemon, id: i64) -> Result<()> {
    use mellifer_box_hetzner::Error as H;
    match hetzner(d)?.release(id as u64).await {
        Ok(()) | Err(H::Api { status: 404, .. }) => Ok(()),
        Err(e) => Err(hz(e)),
    }
}

/// `box.release`: delete a rented box's Hetzner server and remove the box.
pub async fn release(d: &Daemon, p: BoxReleaseParams) -> Result<bool> {
    let name = p.name.trim().to_string();
    if !p.confirm {
        return Err(Error::Invalid(format!(
            "releasing box {name} deletes its server and everything on it; \
             send confirm: true to go ahead"
        )));
    }
    let Some(host) = d.db(|s| s.box_by_name(&name))? else {
        let p = pending(d).get(&name).cloned();
        return match p {
            None => Err(Error::Invalid(format!("no box named {name:?}"))),
            Some(p) if p.state == provision::RENTING => Err(Error::Invalid(format!(
                "box {name} is still being created; release it once it shows installing"
            ))),
            Some(p) => {
                if let Some(id) = p.hetzner_id {
                    delete_server(d, id).await?;
                    audit(
                        d,
                        &format!("released box {name}: Hetzner server {id} deleted"),
                    );
                }
                pending(d).remove(&name);
                Ok(true)
            }
        };
    };
    if crate::homes::is_home(d, &name) {
        return Err(Error::Invalid(format!(
            "Mellifer is always on there. Stop using {name} for that first."
        )));
    }
    let Some(id) = d.db(|s| s.box_rental(&name))?.hetzner_id else {
        return Err(Error::Invalid(format!(
            "box {name} wasn't rented by Mellifer; remove it with: mellifer box rm {name}"
        )));
    };
    let busy = api::box_running(d, &name);
    if busy > 0 {
        return Err(Error::Invalid(format!(
            "box {name} has {busy} run(s) going; pause or stop them first"
        )));
    }
    delete_server(d, id).await?;
    crate::ports::disconnect(d, &host).await;
    d.db(|s| s.remove_box(&name))?;
    audit(
        d,
        &format!("released box {name}: Hetzner server {id} deleted"),
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_must_match_to_the_cent() {
        assert!(price_matches(12.0, 1200));
        assert!(price_matches(12.004, 1200));
        assert!(!price_matches(11.99, 1200));
        assert!(!price_matches(f64::NAN, 1200));
        assert!(!price_matches(f64::INFINITY, 1200));
    }

    #[test]
    fn offers_show_net_and_marked_up_price() {
        let o = Offer {
            server_type: "cx33".into(),
            description: "CX33".into(),
            location: "fsn1".into(),
            cores: 4.0,
            memory_gb: 8.0,
            disk_gb: 80.0,
            architecture: "x86".into(),
            hetzner_net_cents: 899,
            hetzner_gross_cents: 1070,
            mellifer_gross_cents: 1400,
            mellifer_net_cents: 1200,
        };
        let v = offer_view(&o);
        assert_eq!(v.hetzner_net_eur, 8.99);
        assert_eq!(v.price_eur, 10.70);
    }
}
