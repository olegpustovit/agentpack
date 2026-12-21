use app_core::gateway;
use app_core::snapshot::Cache;
use app_core::store::Store;
use std::path::PathBuf;

pub(super) struct Setup {
    pub gateway: gateway::Gateway,
    pub data: PathBuf,
}

pub(super) fn restore() -> (Store, Option<Setup>) {
    std::thread::spawn(|| {
        let data = gateway::config_dir().ok()?;
        let gateway = gateway::load(&data).ok()?.into_iter().next()?;
        let store = Cache::system(gateway.origin())
            .and_then(|cache| cache.load())
            .map(Store::from_snapshot)
            .unwrap_or_default();
        Some((store, Some(Setup { gateway, data })))
    })
    .join()
    .ok()
    .flatten()
    .unwrap_or_default()
}
