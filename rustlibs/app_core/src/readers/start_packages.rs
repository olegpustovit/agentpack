//! The catalog entries the gateway can install while preparing a fresh checkout.
use super::{decode, query_value};
use crate::client::{Client, Error, Timeout};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Server {
    pub name: Box<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<Box<str>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<Box<str>>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub transport: Option<Box<str>>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Item {
    pub name: Box<str>,
    pub source: Box<str>,
    pub publisher: Option<Box<str>>,
    pub spec: Option<Box<str>>,
    pub server: Option<Server>,
}

impl Item {
    pub fn same_package(&self, other: &Self) -> bool {
        match (&self.spec, &other.spec) {
            (Some(spec), Some(other)) => spec == other,
            (None, None) => self
                .server
                .as_ref()
                .zip(other.server.as_ref())
                .is_some_and(|(server, other)| server.name == other.name),
            _ => false,
        }
    }
}

/// The owner's sign-ins whose name or address holds `query`, under the names given in Settings.
pub fn signed_in<'a>(connections: &'a [super::system_panes::Connection], query: &str) -> impl Iterator<Item = Item> + use<'a> {
    let query = query.trim().to_lowercase();
    connections.iter().filter_map(move |login| {
        let url = login.server.as_deref().filter(|url| super::system_actions::browser_address(url))?;
        (login.label.to_lowercase().contains(&query) || url.contains(&query)).then(|| {
            let server = super::project::packages::ServerSpec::remote(super::project::packages::server_name(&login.label), url.into());
            Item {
                name: login.label.clone(),
                source: "Your sign-in".into(),
                server: Some(Server { name: server.name, url: server.url, transport: server.transport, ..Server::default() }),
                ..Item::default()
            }
        })
    })
}

impl Client {
    pub fn start_catalog(&mut self, query: &str) -> Result<Vec<Item>, Error> {
        #[derive(Deserialize)]
        struct Catalog {
            items: Option<Vec<Item>>,
        }
        let path = format!("/api/library/catalog?q={}", query_value(query));
        let catalog: Catalog = decode(self.read(&path, None, Timeout::Minute)?)?;
        Ok(catalog
            .items
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.spec.is_some() || item.server.is_some())
            .collect())
    }
}
