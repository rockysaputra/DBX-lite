//! Where a MONITOR stream comes from: `dbx_app::redis_monitor::start_monitor` over the app services, or a fake
//! in the tests (built over `start_with`).

use dbx_app::redis_monitor::{start_monitor, MonitorConfig, MonitorHandle};

use crate::services::{self, Services};

pub trait MonitorSource: 'static {
    /// Starts the reader task on the dbx-core runtime. The connection is already open
    /// (`Executor::ensure_connected`); an `Err` is shown as the run's failure.
    fn start(&self, connection_id: &str, config: MonitorConfig) -> Result<MonitorHandle, String>;
}

pub struct CoreMonitorSource {
    services: Services,
}

impl CoreMonitorSource {
    pub fn new(services: Services) -> Self {
        Self { services }
    }
}

impl MonitorSource for CoreMonitorSource {
    fn start(&self, connection_id: &str, config: MonitorConfig) -> Result<MonitorHandle, String> {
        let runtime = services::runtime()?;
        Ok(start_monitor(self.services.state.clone(), connection_id.to_string(), config, runtime.handle()))
    }
}
