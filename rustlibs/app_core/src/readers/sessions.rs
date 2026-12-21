use crate::client::{Client, Error, Timeout};
use crate::store::SessionRow;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Terminal {
    running: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Session {
    #[serde(flatten)]
    row: SessionRow,
    state: Terminal,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Project {
    pub directory: Box<str>,
    pub name: Box<str>,
    pub key: Option<Box<str>>,
    pub available: bool,
    pub pack: Option<Pack>,
    pub checkouts: Option<Vec<Checkout>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Pack {
    pub location: Box<str>,
    pub state: Box<str>,
    pub agentpack_id: Option<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Checkout {
    pub directory: Box<str>,
    pub kind: Box<str>,
    pub branch: Option<Box<str>>,
    pub dirty: Option<i64>,
}

impl Client {
    pub fn sessions(&mut self) -> Result<Vec<SessionRow>, Error> {
        let result: Option<Vec<Session>> =
            super::decode(self.read("/api/sessions", None, Timeout::Default)?)?;
        Ok(result
            .unwrap_or_default()
            .into_iter()
            .map(|session| SessionRow {
                running: session.state.running,
                ..session.row
            })
            .collect())
    }

    pub fn projects(&mut self, node: Option<&str>) -> Result<Vec<Project>, Error> {
        Ok(super::decode::<Option<Vec<Project>>>(self.read(
            "/api/projects",
            node,
            Timeout::Default,
        )?)?
        .unwrap_or_default())
    }
}
