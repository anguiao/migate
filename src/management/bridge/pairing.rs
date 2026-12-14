use super::{Management, Phase, State};
use crate::matter::{PairingControl, PairingStatus};
use rs_matter::utils::timers::Instant;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Window {
    Paired,
    Closed,
    Basic { remaining_seconds: u64 },
    Administrator { remaining_seconds: u64 },
}

#[derive(Serialize, Deserialize)]
pub struct Pairing {
    pub window: Window,
    pub manual_code: Option<String>,
    pub qr_payload: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum PairingFailure {
    Waiting(Phase),
    Matter(String),
}

impl From<PairingStatus> for Pairing {
    fn from(status: PairingStatus) -> Self {
        let remaining = |expires: Instant| {
            expires
                .saturating_duration_since(Instant::now())
                .as_micros()
                .div_ceil(1_000_000)
        };
        let window = match status {
            PairingStatus::Paired => Window::Paired,
            PairingStatus::Closed => Window::Closed,
            PairingStatus::OpenWithAdministratorCode { expires_at } => Window::Administrator {
                remaining_seconds: remaining(expires_at),
            },
            PairingStatus::Open {
                expires_at,
                manual_code,
                qr_payload,
            } => {
                return Self {
                    window: Window::Basic {
                        remaining_seconds: remaining(expires_at),
                    },
                    manual_code: Some(manual_code),
                    qr_payload: Some(qr_payload),
                };
            }
        };
        Self {
            window,
            manual_code: None,
            qr_payload: None,
        }
    }
}

impl Management {
    pub(super) fn phase(&self) -> Phase {
        match &*self.state.borrow() {
            State::Waiting(phase) => *phase,
            State::Published { app, .. } if app.is_stopped() => Phase::WaitingForLogin,
            State::Published { control: None, .. } => Phase::InitialReads,
            State::Published {
                control: Some(c), ..
            } if c.listening_port().is_some() => Phase::Running,
            State::Published {
                rebuilding: true, ..
            } => Phase::RebuildingMatter,
            State::Published { .. } => Phase::StartingMatter,
        }
    }

    pub(super) fn control(&self) -> Result<PairingControl, PairingFailure> {
        match &*self.state.borrow() {
            State::Published {
                app,
                control: Some(control),
                ..
            } if !app.is_stopped() => Ok(control.clone()),
            _ => Err(PairingFailure::Waiting(self.phase())),
        }
    }

    pub(crate) async fn pairing(&self, open: bool) -> Result<Pairing, PairingFailure> {
        let control = self.control()?;
        let result = if open {
            control.open().await
        } else {
            control.status().await
        };
        if !control.same_instance(&self.control()?) || control.listening_port().is_none() {
            return Err(PairingFailure::Waiting(self.phase()));
        }
        result
            .map(Into::into)
            .map_err(|error| PairingFailure::Matter(error.to_string()))
    }
}
