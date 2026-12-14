use crate::{
    device::{
        AirConditionerCommand, CommandError, CurtainCommand, FanCommand, HeaterCommand,
        LightColorTarget, LightDimension,
    },
    xiaomi::{
        adapter::{
            self, CommandProperty, CommandStep, DiagnosticObservation, FunctionStatus, LanStatus,
            PathKind, SharedFeedbackStatus,
        },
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
pub(crate) struct Communication {
    pub lan: Option<LanStatus>,
    pub direct_unavailable_reason: Option<String>,
    pub read_only: bool,
    pub usable_control_paths: Vec<PathKind>,
    pub selected_control: Option<PathKind>,
    pub usable_read_paths: Vec<PathKind>,
    pub selected_read: Option<PathKind>,
    pub physical_online: Option<bool>,
    pub notification_source: Option<PathKind>,
    pub unavailable_reason: Option<String>,
    pub sync_limited_reason: Option<String>,
    pub battery_problem: Option<String>,
    pub last_switch_reason: Option<String>,
    pub standard_mode: Option<DiagnosticObservation>,
    pub shared_feedback: Option<SharedFeedbackStatus>,
    pub commands: Vec<Channel>,
    pub functions: Vec<FunctionStatus>,
}
impl From<&adapter::DeviceStatus> for Communication {
    fn from(v: &adapter::DeviceStatus) -> Self {
        Self {
            lan: v.lan.clone(),
            direct_unavailable_reason: v.direct_unavailable_reason.clone(),
            read_only: v.read_only,
            usable_control_paths: v.usable_control_paths.clone(),
            selected_control: v.selected_control,
            usable_read_paths: v.usable_read_paths.clone(),
            selected_read: v.selected_read,
            physical_online: v.physical_online,
            notification_source: v.notification_source,
            unavailable_reason: v.unavailable_reason.clone(),
            sync_limited_reason: v.sync_limited_reason.clone(),
            battery_problem: v.battery_problem.clone(),
            last_switch_reason: v.last_switch_reason.clone(),
            standard_mode: v.standard_mode.clone(),
            shared_feedback: v.shared_feedback.clone(),
            commands: v.commands.iter().map(Channel::from).collect(),
            functions: v.functions.clone(),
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
