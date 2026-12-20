//! An in-memory [`HetznerApi`] for tests (here and in crates that use this one).

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::api::{
    Amount, CreateServer, HetznerApi, Ip, LocationPrice, Named, PublicNet, Server, ServerType,
    SshKey, TypeLocation,
};
use crate::error::{Error, Result};

#[derive(Debug, Default)]
struct State {
    next_id: u64,
    servers: BTreeMap<u64, Server>,
    /// `get_server` calls left before a server reports `running`.
    boot_polls: BTreeMap<u64, u32>,
    ssh_keys: Vec<SshKey>,
    created: Vec<CreateServer>,
    deleted: Vec<u64>,
}

/// Fake Hetzner project. Servers start `initializing` and turn `running` after
/// [`FakeApi::polls_to_boot`] calls to `get_server`.
#[derive(Debug)]
pub struct FakeApi {
    state: Mutex<State>,
    types: Vec<ServerType>,
    /// `get_server` calls before a new server is running (`u32::MAX`: never).
    pub polls_to_boot: u32,
}

impl Default for FakeApi {
    fn default() -> Self {
        Self::new()
    }
}

/// A server type with one monthly price in `fsn1` (net, gross).
pub fn server_type(name: &str, net: &str, gross: &str) -> ServerType {
    ServerType {
        name: name.into(),
        description: name.to_uppercase(),
        cores: 4.0,
        memory: 8.0,
        disk: 80.0,
        architecture: "x86".into(),
        prices: vec![LocationPrice {
            location: "fsn1".into(),
            price_monthly: Amount {
                net: net.into(),
                gross: gross.into(),
            },
        }],
        locations: vec![TypeLocation {
            name: "fsn1".into(),
            available: true,
            deprecation: None,
        }],
        deprecation: None,
    }
}

impl FakeApi {
    /// A project offering `cx33` and `ccx23` in `fsn1`.
    pub fn new() -> Self {
        FakeApi {
            state: Mutex::new(State {
                next_id: 100,
                ..State::default()
            }),
            types: vec![
                server_type("cx33", "8.9900000000", "10.6981000000"),
                server_type("ccx23", "86.4900000000", "102.9231000000"),
            ],
            polls_to_boot: 2,
        }
    }

    /// A project offering exactly `types`.
    pub fn with_types(types: Vec<ServerType>) -> Self {
        FakeApi {
            types,
            ..Self::new()
        }
    }

    /// Add a server that Mellifer did not rent (no label).
    pub fn add_foreign_server(&self, name: &str) -> u64 {
        let mut s = self.state.lock().unwrap();
        s.next_id += 1;
        let id = s.next_id;
        s.servers.insert(
            id,
            Server {
                id,
                name: name.into(),
                status: "running".into(),
                public_net: PublicNet::default(),
                labels: BTreeMap::new(),
                server_type: None,
                location: None,
            },
        );
        id
    }

    /// Every `create_server` request so far.
    pub fn created(&self) -> Vec<CreateServer> {
        self.state.lock().unwrap().created.clone()
    }

    /// Every deleted server id so far.
    pub fn deleted(&self) -> Vec<u64> {
        self.state.lock().unwrap().deleted.clone()
    }

    /// ssh keys in the project.
    pub fn ssh_keys(&self) -> Vec<SshKey> {
        self.state.lock().unwrap().ssh_keys.clone()
    }
}

fn not_found(what: &str) -> Error {
    Error::Api {
        status: 404,
        code: "not_found".into(),
        message: format!("{what} not found"),
    }
}

fn matches_selector(labels: &BTreeMap<String, String>, selector: &str) -> bool {
    selector.split(',').all(|term| match term.split_once('=') {
        Some((k, v)) => labels.get(k).map(String::as_str) == Some(v),
        None => labels.contains_key(term),
    })
}

impl HetznerApi for FakeApi {
    async fn server_types(&self) -> Result<Vec<ServerType>> {
        Ok(self.types.clone())
    }

    async fn create_server(&self, req: &CreateServer) -> Result<Server> {
        let mut s = self.state.lock().unwrap();
        if s.servers.values().any(|x| x.name == req.name) {
            return Err(Error::Api {
                status: 409,
                code: "uniqueness_error".into(),
                message: "server name is already used".into(),
            });
        }
        if !self.types.iter().any(|t| t.name == req.server_type) {
            return Err(Error::Api {
                status: 422,
                code: "invalid_input".into(),
                message: "unknown server type".into(),
            });
        }
        s.next_id += 1;
        let id = s.next_id;
        let server = Server {
            id,
            name: req.name.clone(),
            status: "initializing".into(),
            public_net: PublicNet {
                ipv4: Some(Ip {
                    ip: format!("203.0.113.{}", id % 250),
                }),
                ipv6: Some(Ip {
                    ip: "2001:db8::/64".into(),
                }),
            },
            labels: req.labels.clone(),
            server_type: Some(Named {
                name: req.server_type.clone(),
            }),
            location: Some(Named {
                name: req.location.clone(),
            }),
        };
        s.servers.insert(id, server.clone());
        s.boot_polls.insert(id, self.polls_to_boot);
        s.created.push(req.clone());
        Ok(server)
    }

    async fn get_server(&self, id: u64) -> Result<Server> {
        let mut s = self.state.lock().unwrap();
        let left = s.boot_polls.get(&id).copied().unwrap_or(0);
        if left == 0 {
            if let Some(srv) = s.servers.get_mut(&id) {
                srv.status = "running".into();
            }
        } else if left != u32::MAX {
            s.boot_polls.insert(id, left - 1);
        }
        s.servers
            .get(&id)
            .cloned()
            .ok_or_else(|| not_found("server"))
    }

    async fn delete_server(&self, id: u64) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        s.servers.remove(&id).ok_or_else(|| not_found("server"))?;
        s.deleted.push(id);
        Ok(())
    }

    async fn list_servers(&self, label_selector: &str) -> Result<Vec<Server>> {
        let s = self.state.lock().unwrap();
        Ok(s.servers
            .values()
            .filter(|x| matches_selector(&x.labels, label_selector))
            .cloned()
            .collect())
    }

    async fn find_ssh_key(&self, fingerprint: &str) -> Result<Option<SshKey>> {
        let s = self.state.lock().unwrap();
        Ok(s.ssh_keys
            .iter()
            .find(|k| k.fingerprint == fingerprint)
            .cloned())
    }

    async fn create_ssh_key(
        &self,
        name: &str,
        public_key: &str,
        _labels: &BTreeMap<String, String>,
    ) -> Result<SshKey> {
        let key = crate::ssh_key::PublicKey::parse(public_key).map_err(|m| Error::Api {
            status: 422,
            code: "invalid_input".into(),
            message: m,
        })?;
        let mut s = self.state.lock().unwrap();
        s.next_id += 1;
        let k = SshKey {
            id: s.next_id,
            name: name.into(),
            fingerprint: key.md5_fingerprint(),
            public_key: public_key.into(),
        };
        s.ssh_keys.push(k.clone());
        Ok(k)
    }
}
