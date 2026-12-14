mod communication;
mod details;
pub(crate) use communication::*;
pub(crate) use details::*;

use super::{RelayType, Request, Target};
use crate::{
    app::{
        App,
        catalog::{Alias, Catalog, DeviceList, Operation, SelectionError},
    },
    configuration,
    device::{Command, CommandError, FunctionKey},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum DeviceResult {
    List(DeviceList),
    Show(Box<Details>),
    Alias(Alias),
    Accepted(FunctionKey),
    Configured {
        target: FunctionKey,
        setting: Setting,
        change: Change,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Setting {
    Relay(RelayType),
    Sensor(Option<FunctionKey>),
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Change {
    Changed,
    Unchanged,
    Pending,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum DeviceError {
    Stopped,
    Selection(SelectionError),
    Configuration {
        target: FunctionKey,
        reason: String,
    },
    Control {
        target: FunctionKey,
        error: CommandError,
    },
    UnknownResult(FunctionKey),
}
impl From<SelectionError> for DeviceError {
    fn from(error: SelectionError) -> Self {
        Self::Selection(error)
    }
}

pub(crate) async fn execute(app: &App, request: &Request) -> Result<DeviceResult, DeviceError> {
    if app.is_stopped() {
        return Err(DeviceError::Stopped);
    }
    let catalog = match request {
        Request::Show { .. } => Catalog::for_details(app),
        _ => Catalog::new(app),
    };
    let select = |t: &Target, op| catalog.select(&t.device, t.function.as_deref(), op);
    let (target, setting, change, pending) = match request {
        Request::List { filter, .. } => {
            return Ok(DeviceResult::List(catalog.list(
                filter.query.as_deref(),
                filter.kind.as_deref(),
                filter.issues,
            )));
        }
        Request::Show { device, .. } => {
            let (device, alias) = catalog.lookup(device)?;
            return Ok(match alias {
                Some(alias) => DeviceResult::Alias(alias.clone()),
                None => DeviceResult::Show(Box::new(Details::capture(&catalog, device))),
            });
        }
        Request::SetPower { target, on } => {
            let selected = select(target, Operation::Power)?;
            let target = selected.key;
            drop(catalog);
            return match selected
                .function
                .execute(if *on { Command::On } else { Command::Off })
                .await
            {
                Ok(_) => Ok(DeviceResult::Accepted(target)),
                Err(CommandError::Timeout) => Err(DeviceError::UnknownResult(target)),
                Err(error) => Err(DeviceError::Control { target, error }),
            };
        }
        Request::MapRelay { target, kind } => {
            let key = select(target, Operation::Relay)?.key;
            let pending = catalog.current.derived.published_relays.contains(&key);
            let change = app.map_relay_type(
                &key,
                match kind {
                    RelayType::Switch => configuration::RelayType::Switch,
                    RelayType::Light => configuration::RelayType::Light,
                },
            );
            (key, Setting::Relay(*kind), change, pending)
        }
        Request::Bind { target, source } => {
            let key = select(target, Operation::SensorTarget)?.key;
            let source = select(source, Operation::SensorSource)?.key;
            let change = app.bind_sensor(key.clone(), source.clone());
            (key, Setting::Sensor(Some(source)), change, false)
        }
        Request::Unbind { target } => {
            let key = select(target, Operation::SensorTarget)?.key;
            let change = app.unbind_sensor(&key);
            (key, Setting::Sensor(None), change, false)
        }
        _ => unreachable!("only device requests are dispatched here"),
    };
    let change = match change {
        Err(reason) => return Err(DeviceError::Configuration { target, reason }),
        Ok(false) => Change::Unchanged,
        Ok(true) if pending => Change::Pending,
        Ok(true) => Change::Changed,
    };
    Ok(DeviceResult::Configured {
        target,
        setting,
        change,
    })
}
#[cfg(test)]
mod tests;
