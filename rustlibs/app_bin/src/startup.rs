use app_core::gateway;
use app_core::snapshot::Cache;
use app_core::store::Store;

pub(super) fn restore() -> Store {
    std::thread::spawn(|| {
        let config = gateway::config_dir().ok()?;
        let gateways = gateway::load(&config).ok()?;
        let gateway = gateways.first()?;
        let saved = Cache::system(gateway.origin()).ok()?.load().ok()?;
        Some(Store::from_snapshot(saved))
    })
    .join()
    .ok()
    .flatten()
    .unwrap_or_default()
}
