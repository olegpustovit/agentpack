use crate::client::{Client, Error, Timeout};
use crate::store::Gateway;

impl Client {
    pub fn nodes(&mut self) -> Result<Vec<Gateway>, Error> {
        Ok(super::decode::<Option<Vec<Gateway>>>(self.read(
            "/api/nodes",
            None,
            Timeout::Default,
        )?)?
        .unwrap_or_default())
    }
}
