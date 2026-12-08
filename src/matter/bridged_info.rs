use crate::device::{Availability, PhysicalDevice};
use rs_matter::{
    dm::{
        Cluster, Dataver, HandlerContext, InvokeContext, ReadContext, WriteContext,
        clusters::decl::bridged_device_basic_information as bridged,
    },
    error::{Error, ErrorCode},
    tlv::{TLVBuilderParent, Utf8Str, Utf8StrBuilder},
    with,
};
use std::rc::Rc;
const MAX_LABEL_BYTES: usize = 32;

fn validate_label(label: &str) -> Result<(), Error> {
    if label.len() > MAX_LABEL_BYTES {
        return Err(ErrorCode::ConstraintError.into());
    }
    Ok(())
}

pub(super) struct BridgedHandler {
    device: PhysicalDevice,
    endpoint: u16,
    renamer: Rc<dyn super::bridge::LabelWriter>,
    dataver: Dataver,
    identity: String,
    configuration_version: u32,
    relay: Option<(crate::configuration::Scope, crate::device::FunctionKey)>,
    reported: std::cell::Cell<bool>,
}

impl BridgedHandler {
    pub(super) fn new(
        device: PhysicalDevice,
        dataver: Dataver,
        identity: &super::model::PublishedIdentity,
        renamer: Rc<dyn super::bridge::LabelWriter>,
    ) -> Self {
        let reported = std::cell::Cell::new(device.availability() == Availability::Available);
        let relay = identity.relay.as_ref().map(|relay| {
            (
                relay.scope.clone(),
                crate::device::FunctionKey::new(device.key().clone(), &relay.function_id),
            )
        });
        Self {
            device,
            endpoint: identity.endpoint,
            renamer,
            dataver,
            identity: identity.unique_id.clone(),
            configuration_version: identity.configuration_version,
            relay,
            reported,
        }
    }
}

impl bridged::ClusterHandler for BridgedHandler {
    const CLUSTER: Cluster<'static> = bridged::FULL_CLUSTER
        .with_features(0)
        .with_attrs(with!(required; bridged::AttributeId::UniqueID
                | bridged::AttributeId::NodeLabel
                | bridged::AttributeId::ConfigurationVersion))
        .with_cmds(with!())
        .with_events(with!(bridged::EventId::ReachableChanged));

    fn dataver(&self) -> u32 {
        self.dataver.get()
    }

    fn dataver_changed(&self) {
        self.dataver.changed();
    }

    fn reachable(&self, _ctx: impl ReadContext) -> Result<bool, Error> {
        Ok(self.device.availability() == Availability::Available)
    }

    async fn run(&self, ctx: impl HandlerContext) -> Result<(), Error> {
        let mut changes = self.device.subscribe();
        let mut value = self.device.availability() == Availability::Available;
        loop {
            if self.reported.replace(value) != value {
                bridged::ReachableChanged::emit_for(&ctx, self.endpoint, |builder| {
                    builder.reachable_new_value(value)?.end()
                })?;
                ctx.notify_attr_changed(
                    self.endpoint,
                    Self::CLUSTER.id,
                    bridged::AttributeId::Reachable as _,
                );
            }
            value = changes.changed().await == Availability::Available;
        }
    }

    fn unique_id<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        builder: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        builder.set(&self.identity).map_err(Into::into)
    }

    fn node_label<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        builder: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        let label = match &self.relay {
            Some((scope, key)) => self
                .renamer
                .relay_label(scope, key)
                .expect("a published relay keeps its saved label"),
            None => self.device.label(),
        };
        builder.set(&label).map_err(Into::into)
    }

    /// Frozen for this instance: exactly the committed endpoint version.
    fn configuration_version(&self, _ctx: impl ReadContext) -> Result<u32, Error> {
        Ok(self.configuration_version)
    }

    fn set_node_label(&self, ctx: impl WriteContext, value: Utf8Str<'_>) -> Result<(), Error> {
        validate_label(value)?;
        let changed = match &self.relay {
            Some((scope, key)) => {
                if self.renamer.relay_label(scope, key).as_deref() == Some(value) {
                    false
                } else {
                    self.renamer
                        .write_relay_label(scope, key, value)
                        .map_err(|_| ErrorCode::StdIoError)?;
                    true
                }
            }
            None => {
                if self.device.label() == value {
                    false
                } else {
                    self.renamer
                        .write_label(self.device.key(), value)
                        .map_err(|_| ErrorCode::StdIoError)?;
                    true
                }
            }
        };
        if changed {
            ctx.notify_changed();
        }
        Ok(())
    }

    fn handle_keep_active(
        &self,
        _ctx: impl InvokeContext,
        _request: bridged::KeepActiveRequest<'_>,
    ) -> Result<(), Error> {
        Err(ErrorCode::CommandNotFound.into())
    }
}
