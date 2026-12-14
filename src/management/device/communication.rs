use crate::{
    device::{
        AirConditionerCommand, CommandError, CurtainCommand, FanCommand, HeaterCommand,
        LightColorTarget, LightDimension,
    },
    xiaomi::{
        adapter::{self, CommandProperty, CommandStep, CommunicationStatus, PathKind},
        capability::PropertyBinding,
    },
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LightActions {
    pub brightness: bool,
    pub color: bool,
    pub awaiting_startup: Option<LightDimension>,
    pub awaiting_previous: bool,
    pub last: Option<(LightDimension, Result<(), CommandError>)>,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Intent {
    Power(bool),
    Light {
        power: Option<bool>,
        brightness_percent: Option<f64>,
        color: Option<LightColorTarget>,
    },
    Curtain(CurtainCommand),
    Fan(FanCommand),
    AirConditioner(AirConditionerCommand),
    Heater(HeaterCommand),
}

impl From<&adapter::CommandTarget> for Intent {
    fn from(value: &adapter::CommandTarget) -> Self {
        use adapter::CommandTarget::*;
        match value {
            Power(v) => Self::Power(*v),
            Light(v) => Self::Light {
                power: v.power(),
                brightness_percent: v.brightness_percent(),
                color: v.color_target(),
            },
            Curtain(v) => Self::Curtain(*v),
            Fan(v) => Self::Fan(*v),
            AirConditioner(v) => Self::AirConditioner(*v),
            Heater(v) => Self::Heater(*v),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct CommunicationDetails {
    #[serde(flatten)]
    pub status: CommunicationStatus,
    pub commands: Vec<Channel>,
}
impl From<&adapter::DeviceStatus> for CommunicationDetails {
    fn from(device: &adapter::DeviceStatus) -> Self {
        Self {
            status: device.communication.clone(),
            commands: device.commands.iter().map(Channel::from).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct CommandRecord {
    pub id: u64,
    pub binding: PropertyBinding,
    pub target: Intent,
    pub properties: Vec<CommandProperty>,
    pub actual_path: Option<PathKind>,
    pub result: Option<Result<(), CommandError>>,
    pub steps: Vec<CommandStep>,
}
impl From<&adapter::CommandStatus> for CommandRecord {
    fn from(v: &adapter::CommandStatus) -> Self {
        Self {
            id: v.id,
            binding: v.binding,
            target: Intent::from(&v.target),
            properties: v.properties.clone(),
            actual_path: v.actual_path,
            result: v.result.clone(),
            steps: v.steps.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Channel {
    pub light_actions: Option<LightActions>,
    pub channel: String,
    pub inflight: Option<CommandRecord>,
    pub last: Option<CommandRecord>,
}
impl From<&adapter::ChannelCommands> for Channel {
    fn from(v: &adapter::ChannelCommands) -> Self {
        Self {
            light_actions: v.light_actions.as_ref().map(|a| LightActions {
                brightness: a.brightness.is_some(),
                color: a.color.is_some(),
                awaiting_startup: a.awaiting_startup.map(|t| t.dimension()),
                awaiting_previous: a
                    .awaiting_startup
                    .is_some_and(|t| Some(t) != a.brightness && Some(t) != a.color),
                last: a
                    .last
                    .as_ref()
                    .map(|l| (l.token.dimension(), l.result.clone())),
                revision: a.revision,
            }),
            channel: v.channel.clone(),
            inflight: v.inflight.as_ref().map(CommandRecord::from),
            last: v.last.as_ref().map(CommandRecord::from),
        }
    }
}
