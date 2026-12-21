use crate::client::{Body, Error, ErrorKind};
use serde::de::DeserializeOwned;

pub mod agents;
pub mod crew;
pub mod limits;
pub mod machines;
pub mod sessions;
pub mod settings;
pub mod status;
pub mod system_actions;
pub mod system_panes;
pub mod threads;
pub mod usage;

pub(crate) fn decode<T: DeserializeOwned>(body: Body<'_>) -> Result<T, Error> {
    serde_json::from_slice(body.bytes).map_err(|_| Error {
        kind: ErrorKind::InvalidResponse,
        trace: body.trace,
    })
}
