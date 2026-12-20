//! The slice of the Hetzner Cloud API (<https://docs.hetzner.cloud/reference/cloud>)
//! Mellifer uses, behind the [`HetznerApi`] trait so tests run against
//! [`crate::fake::FakeApi`] with no network.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::token::Token;

/// Hetzner Cloud API base URL.
pub const API_BASE: &str = "https://api.hetzner.cloud/v1";

/// `{price_hourly|price_monthly}: {net, gross}`; decimal strings in euros.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amount {
    pub net: String,
    pub gross: String,
}

/// One server type's price in one location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationPrice {
    pub location: String,
    pub price_monthly: Amount,
}

/// A location a server type is offered in, with its availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeLocation {
    pub name: String,
    /// `false` while the type is temporarily sold out there.
    #[serde(default = "yes")]
    pub available: bool,
    /// Set once Hetzner deprecates the type in this location.
    #[serde(default)]
    pub deprecation: Option<serde_json::Value>,
}

fn yes() -> bool {
    true
}

/// A Hetzner server type (`cx33`, `ccx23`, ...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerType {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub cores: f64,
    /// GB.
    pub memory: f64,
    /// GB.
    pub disk: f64,
    #[serde(default)]
    pub architecture: String,
    #[serde(default)]
    pub prices: Vec<LocationPrice>,
    #[serde(default)]
    pub locations: Vec<TypeLocation>,
    /// Deprecated by Hetzner in favour of `locations[].deprecation`, still sent.
    #[serde(default)]
    pub deprecation: Option<serde_json::Value>,
}

/// `public_net.ipv4` / `public_net.ipv6`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ip {
    pub ip: String,
}

/// `public_net`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicNet {
    #[serde(default)]
    pub ipv4: Option<Ip>,
    #[serde(default)]
    pub ipv6: Option<Ip>,
}

/// `{ "name": ... }`, as nested in a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
}

/// A server, as much of it as Mellifer reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub id: u64,
    pub name: String,
    /// `initializing`, `starting`, `running`, `stopping`, `off`, `deleting`, ...
    pub status: String,
    #[serde(default)]
    pub public_net: PublicNet,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub server_type: Option<Named>,
    #[serde(default)]
    pub location: Option<Named>,
}

/// An ssh key stored in the Hetzner project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshKey {
    pub id: u64,
    pub name: String,
    pub fingerprint: String,
    pub public_key: String,
}

/// `POST /servers` body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateServer {
    pub name: String,
    pub server_type: String,
    pub location: String,
    pub image: String,
    /// ssh key ids or names.
    pub ssh_keys: Vec<String>,
    /// cloud-init `#cloud-config` document.
    pub user_data: String,
    pub labels: BTreeMap<String, String>,
    pub start_after_create: bool,
}

/// The Hetzner calls Mellifer makes. [`HttpApi`] is the real one,
/// [`crate::fake::FakeApi`] the in-memory one for tests.
pub trait HetznerApi: Send + Sync {
    /// `GET /server_types` (all pages).
    fn server_types(&self) -> impl Future<Output = Result<Vec<ServerType>>> + Send;
    /// `POST /servers`.
    fn create_server(&self, req: &CreateServer) -> impl Future<Output = Result<Server>> + Send;
    /// `GET /servers/{id}`.
    fn get_server(&self, id: u64) -> impl Future<Output = Result<Server>> + Send;
    /// `DELETE /servers/{id}`.
    fn delete_server(&self, id: u64) -> impl Future<Output = Result<()>> + Send;
    /// `GET /servers?label_selector=...` (all pages).
    fn list_servers(
        &self,
        label_selector: &str,
    ) -> impl Future<Output = Result<Vec<Server>>> + Send;
    /// `GET /ssh_keys?fingerprint=...`.
    fn find_ssh_key(
        &self,
        fingerprint: &str,
    ) -> impl Future<Output = Result<Option<SshKey>>> + Send;
    /// `POST /ssh_keys`.
    fn create_ssh_key(
        &self,
        name: &str,
        public_key: &str,
        labels: &BTreeMap<String, String>,
    ) -> impl Future<Output = Result<SshKey>> + Send;
}

/// The real client: reqwest over rustls, bearer token auth.
#[derive(Clone)]
pub struct HttpApi {
    http: reqwest::Client,
    token: Token,
    base: String,
}

impl fmt::Debug for HttpApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpApi")
            .field("base", &self.base)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Pagination {
    next_page: Option<u32>,
}
#[derive(Deserialize)]
struct Meta {
    pagination: Option<Pagination>,
}
#[derive(Deserialize)]
struct ServerTypesPage {
    server_types: Vec<ServerType>,
    meta: Option<Meta>,
}
#[derive(Deserialize)]
struct ServersPage {
    servers: Vec<Server>,
    meta: Option<Meta>,
}
#[derive(Deserialize)]
struct OneServer {
    server: Server,
}
#[derive(Deserialize)]
struct SshKeys {
    ssh_keys: Vec<SshKey>,
}
#[derive(Deserialize)]
struct OneSshKey {
    ssh_key: SshKey,
}
#[derive(Deserialize)]
struct ApiErrorBody {
    error: ApiError,
}
#[derive(Deserialize)]
struct ApiError {
    code: String,
    message: String,
}
#[derive(Deserialize)]
struct Ignored {}

fn next_page(meta: Option<Meta>) -> Option<u32> {
    meta.and_then(|m| m.pagination).and_then(|p| p.next_page)
}

impl HttpApi {
    /// A client for `https://api.hetzner.cloud/v1`.
    pub fn new(token: Token) -> Result<Self> {
        Self::with_base(token, API_BASE)
    }

    /// A client for another base URL (a proxy or a future Mellifer backend).
    pub fn with_base(token: Token, base: impl Into<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("mellifer/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| Error::Http(e.to_string()))?;
        Ok(HttpApi {
            http,
            token,
            base: base.into().trim_end_matches('/').to_owned(),
        })
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{}", self.base, path))
            .header(reqwest::header::AUTHORIZATION, self.token.bearer())
    }

    async fn send<T: DeserializeOwned>(&self, req: reqwest::RequestBuilder) -> Result<T> {
        let resp = req
            .send()
            .await
            .map_err(|e| Error::Http(e.without_url().to_string()))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| Error::Http(e.without_url().to_string()))?;
        if !status.is_success() {
            return Err(api_error(status.as_u16(), &body));
        }
        let body = if body.trim().is_empty() { "{}" } else { &body };
        serde_json::from_str(body).map_err(|e| Error::Decode(e.to_string()))
    }
}

/// Turn a non-2xx body into [`Error::Api`]; Hetzner sends `{"error":{"code","message"}}`.
pub(crate) fn api_error(status: u16, body: &str) -> Error {
    match serde_json::from_str::<ApiErrorBody>(body) {
        Ok(b) => Error::Api {
            status,
            code: b.error.code,
            message: b.error.message,
        },
        Err(_) => Error::Api {
            status,
            code: "unknown".into(),
            message: body.chars().take(200).collect(),
        },
    }
}

impl HetznerApi for HttpApi {
    async fn server_types(&self) -> Result<Vec<ServerType>> {
        let mut out = Vec::new();
        let mut page = Some(1);
        while let Some(p) = page {
            let r: ServerTypesPage = self
                .send(
                    self.req(reqwest::Method::GET, "/server_types")
                        .query(&[("per_page", "50"), ("page", &p.to_string())]),
                )
                .await?;
            out.extend(r.server_types);
            page = next_page(r.meta);
        }
        Ok(out)
    }

    async fn create_server(&self, req: &CreateServer) -> Result<Server> {
        let r: OneServer = self
            .send(self.req(reqwest::Method::POST, "/servers").json(req))
            .await?;
        Ok(r.server)
    }

    async fn get_server(&self, id: u64) -> Result<Server> {
        let r: OneServer = self
            .send(self.req(reqwest::Method::GET, &format!("/servers/{id}")))
            .await?;
        Ok(r.server)
    }

    async fn delete_server(&self, id: u64) -> Result<()> {
        let _: Ignored = self
            .send(self.req(reqwest::Method::DELETE, &format!("/servers/{id}")))
            .await?;
        Ok(())
    }

    async fn list_servers(&self, label_selector: &str) -> Result<Vec<Server>> {
        let mut out = Vec::new();
        let mut page = Some(1);
        while let Some(p) = page {
            let r: ServersPage = self
                .send(self.req(reqwest::Method::GET, "/servers").query(&[
                    ("label_selector", label_selector),
                    ("per_page", "50"),
                    ("page", &p.to_string()),
                ]))
                .await?;
            out.extend(r.servers);
            page = next_page(r.meta);
        }
        Ok(out)
    }

    async fn find_ssh_key(&self, fingerprint: &str) -> Result<Option<SshKey>> {
        let r: SshKeys = self
            .send(
                self.req(reqwest::Method::GET, "/ssh_keys")
                    .query(&[("fingerprint", fingerprint)]),
            )
            .await?;
        Ok(r.ssh_keys.into_iter().next())
    }

    async fn create_ssh_key(
        &self,
        name: &str,
        public_key: &str,
        labels: &BTreeMap<String, String>,
    ) -> Result<SshKey> {
        let body = serde_json::json!({ "name": name, "public_key": public_key, "labels": labels });
        let r: OneSshKey = self
            .send(self.req(reqwest::Method::POST, "/ssh_keys").json(&body))
            .await?;
        Ok(r.ssh_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_server_types_page() {
        let body = r#"{"server_types":[{"id":1,"name":"cx33","description":"CX33","cores":4,
          "memory":8.0,"disk":80,"architecture":"x86","cpu_type":"shared","deprecation":null,
          "prices":[{"location":"fsn1","price_hourly":{"net":"0.0144","gross":"0.0171"},
            "price_monthly":{"net":"8.9900000000","gross":"10.6981000000"},
            "included_traffic":21990232555520,"price_per_tb_traffic":{"net":"1","gross":"1.19"}}],
          "locations":[{"id":1,"name":"fsn1","deprecation":null,"available":true}]}],
          "meta":{"pagination":{"page":1,"per_page":50,"previous_page":null,"next_page":null,
            "last_page":1,"total_entries":1}}}"#;
        let p: ServerTypesPage = serde_json::from_str(body).unwrap();
        assert_eq!(p.server_types[0].name, "cx33");
        assert_eq!(
            p.server_types[0].prices[0].price_monthly.net,
            "8.9900000000"
        );
        assert!(p.server_types[0].locations[0].available);
        assert_eq!(next_page(p.meta), None);
    }

    #[test]
    fn decodes_server() {
        let body = r#"{"server":{"id":42,"name":"box-a","status":"running","created":"x",
          "public_net":{"ipv4":{"id":1,"ip":"1.2.3.4","blocked":false,"dns_ptr":"x"},
            "ipv6":{"id":2,"ip":"2a01:4f8::/64","blocked":false,"dns_ptr":[]},
            "floating_ips":[],"firewalls":[]},
          "labels":{"mellifer":"1"},"server_type":{"id":1,"name":"cx33"},
          "location":{"id":1,"name":"fsn1"}},"action":{"id":1}}"#;
        let s: OneServer = serde_json::from_str(body).unwrap();
        assert_eq!(s.server.public_net.ipv4.unwrap().ip, "1.2.3.4");
        assert_eq!(s.server.labels["mellifer"], "1");
    }

    #[test]
    fn create_body_shape() {
        let req = CreateServer {
            name: "a".into(),
            server_type: "cx33".into(),
            location: "fsn1".into(),
            image: "ubuntu-24.04".into(),
            ssh_keys: vec!["7".into()],
            user_data: "#cloud-config\n".into(),
            labels: [("mellifer".to_owned(), "1".to_owned())].into(),
            start_after_create: true,
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["labels"]["mellifer"], "1");
        assert_eq!(v["ssh_keys"][0], "7");
        assert_eq!(v["image"], "ubuntu-24.04");
    }

    #[test]
    fn errors_parse_and_never_hold_the_token() {
        let e = api_error(
            401,
            r#"{"error":{"code":"unauthorized","message":"unable to authenticate"}}"#,
        );
        assert_eq!(
            e.to_string(),
            "Hetzner API 401: unauthorized: unable to authenticate"
        );
        let e = api_error(502, "<html>bad gateway</html>");
        assert!(matches!(e, Error::Api { status: 502, .. }));

        let api = HttpApi::new(Token::new("tok-should-not-show")).unwrap();
        assert!(!format!("{api:?}").contains("tok-should-not-show"));
    }
}
