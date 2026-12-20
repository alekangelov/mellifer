//! Rent and release boxes on the user's own Hetzner Cloud account.
//!
//! A rented box is an Ubuntu 24.04 server with a `mellifer` user that the user's ssh
//! key can log in to, and the official, unmodified `claude` and `codex` installed.
//! Nothing on it is signed in; the user runs `claude` and `codex` there once. After
//! that it is an ordinary ssh box (docs/BOXES.md): no WireGuard, no inbound ports on
//! the Mac, nothing but ssh open on the box.
//!
//! The API token comes from `HCLOUD_TOKEN` or `~/.mellifer/hcloud-token` (mode 0600)
//! and is never logged or put in an error. Only `*.pub` key files are ever read.
//! Every server Mellifer creates is labelled `mellifer=1`; [`Boxes::release`] refuses
//! servers without that label.
//!
//! Renting costs the user money. Callers show [`Boxes::quote`] (or [`Boxes::prices`])
//! and get a yes before calling [`Boxes::rent`].
//!
//! # CLI use (wired up in crates/daemon/src/rent.rs and crates/cli)
//!
//! ```text
//! $ mellifer box prices
//! TYPE   CPU  RAM   DISK  WHERE  HETZNER/MO  MELLIFER/MO
//! cx33   4    8GB   80GB  fsn1   €8.99       €12.00
//!
//! $ mellifer box rent pine --type cx33 --location fsn1 --key ~/.ssh/id_ed25519.pub
//! Rent cx33 in fsn1 for €10.70/mo (Hetzner, incl. VAT) on your Hetzner account? [y/N] y
//! pine is up: ssh mellifer@203.0.113.7
//! Sign in once on the box: ssh mellifer@203.0.113.7, then run `claude` and `codex`.
//!
//! $ mellifer box release pine     # asks first; deletes the Hetzner server
//! ```
//!
//! ```no_run
//! # async fn demo() -> mellifer_box_hetzner::Result<()> {
//! use mellifer_box_hetzner::{Boxes, HttpApi, Token};
//! let home = std::path::Path::new("/Users/me/.mellifer");
//! let boxes = Boxes::new(HttpApi::new(Token::load(home)?)?);
//! let q = boxes.quote("cx33", "fsn1").await?;
//! println!("{} a month", mellifer_box_hetzner::price::format_eur(q.hetzner_gross_cents));
//! let b = boxes
//!     .rent("pine", "cx33", "fsn1", "/Users/me/.ssh/id_ed25519.pub".as_ref())
//!     .await?;
//! println!("ssh {}", b.ssh_dest.unwrap());
//! boxes.release(b.id).await?;
//! # Ok(()) }
//! ```

pub mod api;
pub mod cloud_init;
pub mod error;
pub mod fake;
pub mod price;
pub mod ssh_key;
pub mod token;

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

pub use api::{CreateServer, HetznerApi, HttpApi, Server};
pub use error::{Error, Result};
pub use ssh_key::PublicKey;
pub use token::Token;

/// Label on every server and ssh key Mellifer creates.
pub const LABEL_KEY: &str = "mellifer";
/// Its value.
pub const LABEL_VALUE: &str = "1";
/// Image every box boots.
pub const IMAGE: &str = "ubuntu-24.04";

/// A box Mellifer rented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RentedBox {
    /// Hetzner server id; pass it to [`Boxes::release`].
    pub id: u64,
    pub name: String,
    /// Hetzner status (`running`, `initializing`, `off`, ...).
    pub status: String,
    pub server_type: Option<String>,
    pub location: Option<String>,
    /// Always set on a box returned by [`Boxes::rent`].
    pub ipv4: Option<Ipv4Addr>,
    /// The box's IPv6 network, e.g. `2a01:4f8::/64`.
    pub ipv6: Option<String>,
    /// `mellifer@<ipv4>`, what `mellifer box add` and `ssh` take.
    pub ssh_dest: Option<String>,
}

impl From<Server> for RentedBox {
    fn from(s: Server) -> Self {
        let ipv4 = s
            .public_net
            .ipv4
            .as_ref()
            .and_then(|i| i.ip.parse::<Ipv4Addr>().ok());
        RentedBox {
            id: s.id,
            name: s.name,
            status: s.status,
            server_type: s.server_type.map(|t| t.name),
            location: s.location.map(|l| l.name),
            ipv4,
            ipv6: s.public_net.ipv6.map(|i| i.ip),
            ssh_dest: ipv4.map(|ip| format!("{}@{ip}", cloud_init::BOX_USER)),
        }
    }
}

/// One server type in one location, with prices in euro cents.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub server_type: String,
    pub description: String,
    pub location: String,
    pub cores: f64,
    pub memory_gb: f64,
    pub disk_gb: f64,
    pub architecture: String,
    /// Hetzner's monthly list price without VAT.
    pub hetzner_net_cents: i64,
    /// Hetzner's monthly price with the account's VAT: what the user's own
    /// Hetzner account is billed today.
    pub hetzner_gross_cents: i64,
    /// Gross price plus 30%, rounded up to a whole euro.
    pub mellifer_gross_cents: i64,
    /// Net price plus 30%, rounded up to a whole euro: the figure in the
    /// docs/PLAN_90_DAYS.md price table (which is ex-VAT).
    pub mellifer_net_cents: i64,
}

/// Rents, lists and releases boxes through a [`HetznerApi`].
#[derive(Debug)]
pub struct Boxes<A> {
    api: A,
    boot_timeout: Duration,
    poll_every: Duration,
}

/// Check a box name is a valid hostname (Hetzner uses it as one).
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(Error::BadName(name.to_owned()))
    }
}

fn our_labels() -> BTreeMap<String, String> {
    [(LABEL_KEY.to_owned(), LABEL_VALUE.to_owned())].into()
}

fn is_ours(s: &Server) -> bool {
    s.labels.get(LABEL_KEY).map(String::as_str) == Some(LABEL_VALUE)
}

/// Poll `get_server` until the server is `running`, every `poll_every`, for at most
/// `timeout`. On timeout the error names the server id, since it already costs money.
pub async fn wait_until_running<A: HetznerApi>(
    api: &A,
    id: u64,
    timeout: Duration,
    poll_every: Duration,
) -> Result<Server> {
    let start = tokio::time::Instant::now();
    loop {
        let s = api.get_server(id).await?;
        if s.status == "running" {
            return Ok(s);
        }
        if start.elapsed() >= timeout {
            return Err(Error::NotRunning {
                id,
                status: s.status,
                waited_secs: start.elapsed().as_secs(),
            });
        }
        tokio::time::sleep(poll_every).await;
    }
}

impl<A: HetznerApi> Boxes<A> {
    /// Wait up to 5 minutes for a new box, polling every 3 seconds.
    pub fn new(api: A) -> Self {
        Boxes {
            api,
            boot_timeout: Duration::from_secs(300),
            poll_every: Duration::from_secs(3),
        }
    }

    /// Change how long [`Boxes::rent`] waits for the server to run.
    pub fn with_wait(mut self, timeout: Duration, poll_every: Duration) -> Self {
        self.boot_timeout = timeout;
        self.poll_every = poll_every;
        self
    }

    /// The underlying API.
    pub fn api(&self) -> &A {
        &self.api
    }

    /// Every server type and location on offer, cheapest first. Skips deprecated
    /// and sold-out combinations.
    pub async fn prices(&self) -> Result<Vec<Offer>> {
        let mut out = Vec::new();
        for t in self.api.server_types().await? {
            if t.deprecation.is_some() {
                continue;
            }
            for p in &t.prices {
                let loc = t.locations.iter().find(|l| l.name == p.location);
                if loc.is_some_and(|l| !l.available || l.deprecation.is_some()) {
                    continue;
                }
                let (Some(net), Some(gross)) = (
                    price::parse_cents(&p.price_monthly.net),
                    price::parse_cents(&p.price_monthly.gross),
                ) else {
                    continue;
                };
                out.push(Offer {
                    server_type: t.name.clone(),
                    description: t.description.clone(),
                    location: p.location.clone(),
                    cores: t.cores,
                    memory_gb: t.memory,
                    disk_gb: t.disk,
                    architecture: t.architecture.clone(),
                    hetzner_net_cents: net,
                    hetzner_gross_cents: gross,
                    mellifer_gross_cents: price::mellifer_monthly_cents(gross),
                    mellifer_net_cents: price::mellifer_monthly_cents(net),
                });
            }
        }
        out.sort_by(|a, b| {
            (a.hetzner_net_cents, &a.server_type, &a.location).cmp(&(
                b.hetzner_net_cents,
                &b.server_type,
                &b.location,
            ))
        });
        Ok(out)
    }

    /// The price of one server type in one location, to show before renting.
    pub async fn quote(&self, server_type: &str, location: &str) -> Result<Offer> {
        self.prices()
            .await?
            .into_iter()
            .find(|o| o.server_type == server_type && o.location == location)
            .ok_or_else(|| Error::NoSuchOffer {
                server_type: server_type.into(),
                location: location.into(),
            })
    }

    /// Rent a box: make sure the user's public key is in the Hetzner project, create
    /// the server with Mellifer's cloud-init, and wait until it runs. Costs money:
    /// confirm with the user first.
    ///
    /// The returned box is running but cloud-init may still be installing for a few
    /// minutes; `/var/lib/mellifer/ready` appears on the box when it is done.
    pub async fn rent(
        &self,
        name: &str,
        server_type: &str,
        location: &str,
        pubkey_path: &Path,
    ) -> Result<RentedBox> {
        validate_name(name)?;
        let key = PublicKey::read(pubkey_path)?;
        let fp = key.md5_fingerprint();
        let key_id = match self.api.find_ssh_key(&fp).await? {
            Some(k) => k.id,
            None => {
                let key_name = format!("mellifer-{}", fp.replace(':', "").get(..12).unwrap_or(""));
                self.api
                    .create_ssh_key(&key_name, &key.line(), &our_labels())
                    .await?
                    .id
            }
        };
        let req = CreateServer {
            name: name.into(),
            server_type: server_type.into(),
            location: location.into(),
            image: IMAGE.into(),
            ssh_keys: vec![key_id.to_string()],
            user_data: cloud_init::user_data(&key),
            labels: our_labels(),
            start_after_create: true,
        };
        let created = self.api.create_server(&req).await?;
        let s =
            wait_until_running(&self.api, created.id, self.boot_timeout, self.poll_every).await?;
        let b = RentedBox::from(s);
        if b.ipv4.is_none() {
            return Err(Error::NoIpv4(b.id));
        }
        Ok(b)
    }

    /// Delete a box Mellifer rented. Refuses servers without the `mellifer=1` label.
    /// Costs nothing; destroys the box and everything on it.
    pub async fn release(&self, id: u64) -> Result<()> {
        let s = self.api.get_server(id).await?;
        if !is_ours(&s) {
            return Err(Error::NotOurs(id));
        }
        self.api.delete_server(id).await
    }

    /// Every box Mellifer rented in this Hetzner project.
    pub async fn list(&self) -> Result<Vec<RentedBox>> {
        let sel = format!("{LABEL_KEY}={LABEL_VALUE}");
        let mut v: Vec<RentedBox> = self
            .api
            .list_servers(&sel)
            .await?
            .into_iter()
            .filter(is_ours)
            .map(RentedBox::from)
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    /// Find a rented box by name (for `mellifer box release <name>`).
    pub async fn find(&self, name: &str) -> Result<Option<RentedBox>> {
        Ok(self.list().await?.into_iter().find(|b| b.name == name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeApi;
    use crate::ssh_key::tests::{FINGERPRINT, KEY};

    fn key_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("id_ed25519.pub");
        std::fs::write(&p, format!("{KEY}\n")).unwrap();
        (d, p)
    }

    fn boxes() -> Boxes<FakeApi> {
        Boxes::new(FakeApi::new()).with_wait(Duration::from_secs(60), Duration::from_secs(1))
    }

    #[tokio::test(start_paused = true)]
    async fn rent_uploads_key_once_and_returns_ssh_dest() {
        let (_d, key) = key_file();
        let b = boxes();
        let r = b.rent("pine", "cx33", "fsn1", &key).await.unwrap();
        assert_eq!(r.name, "pine");
        assert_eq!(r.status, "running");
        let ip = r.ipv4.unwrap();
        assert_eq!(
            r.ssh_dest.as_deref(),
            Some(format!("mellifer@{ip}").as_str())
        );

        let keys = b.api().ssh_keys();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].fingerprint, FINGERPRINT);

        let req = &b.api().created()[0];
        assert_eq!(req.image, "ubuntu-24.04");
        assert_eq!(req.labels["mellifer"], "1");
        assert_eq!(req.ssh_keys, vec![keys[0].id.to_string()]);
        assert!(req.user_data.starts_with("#cloud-config"));

        // A second box reuses the key.
        b.rent("oak", "cx33", "fsn1", &key).await.unwrap();
        assert_eq!(b.api().ssh_keys().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn rent_checks_name_and_key_path_before_calling_hetzner() {
        let (d, _) = key_file();
        let b = boxes();
        let priv_path = d.path().join("id_ed25519");
        assert!(matches!(
            b.rent("pine", "cx33", "fsn1", &priv_path).await,
            Err(Error::NotPublicKeyPath(_))
        ));
        let (_d2, key) = key_file();
        for bad in ["", "Pine", "-a", "a-", "a_b", &"x".repeat(64)] {
            assert!(matches!(
                b.rent(bad, "cx33", "fsn1", &key).await,
                Err(Error::BadName(_))
            ));
        }
        assert!(b.api().created().is_empty());
        assert!(b.api().ssh_keys().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn rent_times_out_naming_the_server() {
        let (_d, key) = key_file();
        let mut api = FakeApi::new();
        api.polls_to_boot = u32::MAX;
        let b = Boxes::new(api).with_wait(Duration::from_secs(30), Duration::from_secs(5));
        match b.rent("pine", "cx33", "fsn1", &key).await {
            Err(Error::NotRunning {
                id,
                status,
                waited_secs,
            }) => {
                assert_eq!(status, "initializing");
                assert!(waited_secs >= 30);
                // The server exists and can be released.
                b.release(id).await.unwrap();
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn release_refuses_servers_mellifer_did_not_rent() {
        let b = boxes();
        let theirs = b.api().add_foreign_server("prod-db");
        assert!(matches!(b.release(theirs).await, Err(Error::NotOurs(_))));
        assert!(b.api().deleted().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn list_and_release() {
        let (_d, key) = key_file();
        let b = boxes();
        b.api().add_foreign_server("prod-db");
        let oak = b.rent("oak", "cx33", "fsn1", &key).await.unwrap();
        b.rent("ash", "ccx23", "fsn1", &key).await.unwrap();
        let names: Vec<_> = b
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|x| x.name)
            .collect();
        assert_eq!(names, ["ash", "oak"]);
        assert_eq!(b.find("oak").await.unwrap().unwrap().id, oak.id);

        b.release(oak.id).await.unwrap();
        assert_eq!(b.api().deleted(), vec![oak.id]);
        assert_eq!(b.list().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn prices_and_quote() {
        let b = boxes();
        let p = b.prices().await.unwrap();
        assert_eq!(p[0].server_type, "cx33");
        assert_eq!(p[0].hetzner_net_cents, 899);
        assert_eq!(p[0].hetzner_gross_cents, 1070);
        assert_eq!(p[0].mellifer_net_cents, 1200); // matches the plan table
        assert_eq!(p[0].mellifer_gross_cents, 1400);
        let q = b.quote("ccx23", "fsn1").await.unwrap();
        assert_eq!(q.mellifer_net_cents, 11300);
        assert!(matches!(
            b.quote("cx33", "ash").await,
            Err(Error::NoSuchOffer { .. })
        ));
    }

    #[tokio::test]
    async fn prices_skip_sold_out_and_deprecated() {
        let mut sold_out = fake::server_type("cx22", "3.79", "4.51");
        sold_out.locations[0].available = false;
        let mut old = fake::server_type("cx11", "3.29", "3.92");
        old.deprecation = Some(serde_json::json!({"announced": "2024-01-01"}));
        let ok = fake::server_type("cx33", "8.99", "10.70");
        let b = Boxes::new(FakeApi::with_types(vec![sold_out, old, ok]));
        let names: Vec<_> = b
            .prices()
            .await
            .unwrap()
            .into_iter()
            .map(|o| o.server_type)
            .collect();
        assert_eq!(names, ["cx33"]);
    }
}
