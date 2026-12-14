//! Process-wide management state. Device reads always use a fresh catalog.
mod auth;
mod pairing;
mod report;

pub use auth::{AuthFailure, AuthOperation, AuthOutcome, LoginChallenge};
pub use pairing::{Pairing, PairingFailure, Window};
pub use report::*;

use crate::{
    app::{
        App,
        catalog::{Catalog, Counts, Device, Issue, Status as DeviceStatus},
    },
    matter::PairingControl,
    xiaomi::{
        adapter::{AdapterStatus, GatewayStatus, PathPriority},
        auth::{AuthReport, BridgeAuth},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Instant,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    CorruptCredentials,
    WaitingForLogin,
    PreparingDevices,
    WaitingForHome,
    InitialReads,
    StartingMatter,
    RebuildingMatter,
    Running,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub uptime_seconds: u64,
    pub data_dir: PathBuf,
    pub configured_port: u16,
    pub listening_port: Option<u16>,
    pub phase: Phase,
    pub pairing: Option<Window>,
    pub auth: Option<AccountStatus>,
    pub active_auth: Option<AuthOperation>,
    pub adapter: Option<Adapter>,
    pub configuration: Option<Configuration>,
    pub counts: Option<Counts>,
    pub issues: Vec<DeviceIssues>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceIssues {
    pub did: String,
    pub name: String,
    pub reasons: Vec<Issue>,
}

fn summarize_devices(devices: impl IntoIterator<Item = Device>) -> (Counts, Vec<DeviceIssues>) {
    let mut counts = Counts::default();
    // Keep catalog order within each priority without sorting the whole catalog.
    let mut issues: [Vec<DeviceIssues>; 3] = Default::default();
    for device in devices {
        counts.include(&device);
        if device.issues.is_empty() {
            continue;
        }
        let priority = match device.status {
            DeviceStatus::Unavailable => 0,
            DeviceStatus::Pending => 1,
            _ => 2,
        };
        issues[priority].push(DeviceIssues {
            did: device.did,
            name: device.name,
            reasons: device.issues,
        });
    }
    (counts, issues.into_iter().flatten().collect())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Configuration {
    pub root_version: u32,
    pub pending: bool,
    pub failure: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Adapter {
    pub gateway: Gateway,
    pub catalog_problem: Option<String>,
    pub priority: Priority,
    pub local_connected: bool,
    pub last_switch_reason: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Gateway {
    Discovering,
    Connecting(String),
    Connected(String),
    Unavailable(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Priority {
    LocalFirst,
    CloudFirst,
}

impl From<&AdapterStatus> for Adapter {
    fn from(source: &AdapterStatus) -> Self {
        Self {
            gateway: match &source.gateway {
                GatewayStatus::Discovering => Gateway::Discovering,
                GatewayStatus::Connecting(id) => Gateway::Connecting(id.clone()),
                GatewayStatus::Connected(id) => Gateway::Connected(id.clone()),
                GatewayStatus::Unavailable(reason) => Gateway::Unavailable(reason.clone()),
            },
            catalog_problem: source.catalog_problem.clone(),
            priority: match source.routing.priority {
                PathPriority::LocalFirst => Priority::LocalFirst,
                PathPriority::CloudFirst => Priority::CloudFirst,
            },
            local_connected: source.routing.local_connected,
            last_switch_reason: source.routing.last_switch_reason.clone(),
        }
    }
}

enum State {
    Waiting(Phase),
    Published {
        app: Rc<App>,
        control: Option<PairingControl>,
        rebuilding: bool,
    },
}

pub(crate) struct Management {
    started: Instant,
    data_dir: PathBuf,
    port: u16,
    state: RefCell<State>,
    report: RefCell<BridgeAuth>,
    adapter: RefCell<Option<Adapter>>,
    active: Cell<Option<AuthOperation>>,
}

impl Management {
    pub(crate) fn new(report: impl Into<BridgeAuth>, data_dir: PathBuf, port: u16) -> Self {
        let report = report.into();
        let phase = match &report {
            BridgeAuth::CorruptCredentials => Phase::CorruptCredentials,
            BridgeAuth::Report(report) if report.account.is_none() => Phase::WaitingForLogin,
            BridgeAuth::Report(_) => Phase::PreparingDevices,
        };
        Self {
            started: Instant::now(),
            data_dir,
            port,
            state: RefCell::new(State::Waiting(phase)),
            report: RefCell::new(report),
            adapter: RefCell::default(),
            active: Cell::default(),
        }
    }

    pub(crate) fn credentials_corrupt(&self) -> bool {
        matches!(*self.report.borrow(), BridgeAuth::CorruptCredentials)
    }

    pub(crate) fn wait_for_login(&self) {
        self.state.replace(State::Waiting(Phase::WaitingForLogin));
        self.adapter.take();
        self.replace(AuthReport::not_signed_in(report::now()));
    }
    pub(crate) fn prepare_devices(&self) {
        self.state.replace(State::Waiting(Phase::PreparingDevices));
    }
    pub(crate) fn wait_for_home(&self) {
        self.state.replace(State::Waiting(Phase::WaitingForHome));
    }
    pub(crate) fn publish(&self, app: Rc<App>) {
        self.state.replace(State::Published {
            app,
            control: None,
            rebuilding: false,
        });
    }
    pub(crate) fn set_pairing(&self, next: PairingControl) {
        if let State::Published {
            control,
            rebuilding,
            ..
        } = &mut *self.state.borrow_mut()
        {
            *rebuilding = control.replace(next).is_some();
        }
    }
    pub(crate) fn app(&self) -> Result<Rc<App>, Phase> {
        match &*self.state.borrow() {
            State::Waiting(phase) => Err(*phase),
            State::Published { app, .. } if app.is_stopped() => Err(Phase::WaitingForLogin),
            State::Published { app, .. } => Ok(app.clone()),
        }
    }

    pub(crate) fn update_adapter(&self, status: AdapterStatus) {
        let next = Adapter::from(&status);
        self.replace(status.auth);
        let old = self.adapter.borrow_mut().replace(next.clone());
        if old.as_ref().is_none_or(|s| s.gateway != next.gateway) {
            log::info!("Gateway: {:?}", next.gateway);
        }
        if old
            .as_ref()
            .is_none_or(|s| s.catalog_problem != next.catalog_problem)
            && let Some(problem) = next.catalog_problem
        {
            log::warn!("Device description: {problem}");
        }
    }

    pub(crate) async fn status(&self) -> Status {
        // Capture the catalog after the only await, so logout can revoke access
        // while the Matter runner is replying.
        let pairing = self.pairing(false).await.ok().map(|p| p.window);
        let mut status = Status {
            version: env!("CARGO_PKG_VERSION").into(),
            uptime_seconds: self.started.elapsed().as_secs(),
            data_dir: self.data_dir.clone(),
            configured_port: self.port,
            listening_port: None,
            phase: self.phase(),
            pairing,
            auth: None,
            active_auth: self.active.get(),
            adapter: None,
            configuration: None,
            counts: None,
            issues: Vec::new(),
        };
        if let Ok(app) = self.app() {
            let catalog = Catalog::new(&app);
            let diagnostics = &catalog.diagnostics;
            status.auth = Some(AccountStatus::capture(
                &diagnostics.auth,
                diagnostics.certificate_status,
            ));
            status.adapter = Some(Adapter::from(diagnostics));
            status.listening_port = self.control().ok().and_then(|c| c.listening_port());
            status.configuration = Some(Configuration {
                root_version: catalog.current.configuration.root_version,
                pending: app.pending(),
                failure: app.failure(),
            });
            let (counts, issues) = summarize_devices(catalog.into_devices());
            status.counts = Some(counts);
            status.issues = issues;
        } else {
            if let BridgeAuth::Report(report) = &*self.report.borrow() {
                status.auth = Some(AccountStatus::at(report, report::now()));
            }
            status.adapter = self.adapter.borrow().clone();
        }
        status
    }
}

#[cfg(test)]
mod tests;
