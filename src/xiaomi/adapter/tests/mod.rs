mod air_conditioner;
pub(crate) mod app_source;
mod bhf;
mod bhf_direct;
mod bootstrap;
mod cloud_batch;
mod cloud_refresh;
mod commands;
mod composition;
mod credentials;
mod descriptions;
mod diagnostics;
mod fan;
mod group_composition;
mod groups;
mod heater;
mod home_rematch;
mod http_routing;
mod initial_reads;
mod lan;
mod legacy_miio;
mod lighting;
mod list_scheduling;
mod local_device_errors;
mod local_recovery;
mod local_sessions;
mod membership;
mod mijia_recovery;
mod notifications;
mod observation_lifetimes;
mod panel_catalog;
mod pending;
mod property_refresh;
mod refresh_scheduling;
mod relations;
mod relay;
mod repair;
mod repair_planning;
mod repair_restart;
mod repair_state;
mod repair_takeover;
mod send_boundary;
mod source_runtime;
mod subscriptions;
mod support;

use super::{
    bootstrap::Clock,
    observations::{Observation, Origin},
    *,
};
use crate::storage::tests::XiaomiTestFixture;
use support::*;

mod urn_updates;

mod sensors;

mod curtain;
mod states;

pub(crate) use super::model::{
    CommandProperty, LanStatus, SharedFanSpeedStatus, SharedFeedbackStatus,
};

impl super::state::Context {
    fn remove(self: &std::rc::Rc<Self>, did: &str) -> Result<(), AdapterError> {
        self.withdraw(
            std::collections::BTreeMap::from([(
                crate::device::DeviceKey::new("xiaomi", did),
                crate::configuration::Withdrawal::Removed,
            )]),
            None,
        )
    }
}
