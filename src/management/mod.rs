pub mod bridge;
pub mod device;
pub(crate) mod local;
mod request;

pub use crate::configuration::RelayType;
use crate::{
    app::catalog::{Candidate, Catalog, Operation},
    xiaomi::auth::AuthService,
};
use bridge::{
    AuthFailure, AuthOperation, AuthOutcome, LoginChallenge, Management, Pairing, PairingFailure,
    Phase, Status,
};
use device::{DeviceError, DeviceResult};
pub use request::{Filter, Request, Target};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) enum Response {
    Status(Box<Status>),
    Device(DeviceResult),
    Candidates(Vec<Candidate>),
    Auth(AuthOutcome),
    Pairing(Pairing),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Failure {
    InvalidRequest,
    Waiting(Phase),
    Device(DeviceError),
    Auth(AuthFailure),
    Pairing(PairingFailure),
}

struct Service<'a, C, W> {
    management: &'a Management,
    auth: &'a AuthService,
    credentials_changed: C,
    wait_for_logout: W,
}

impl<C: Fn(), W: AsyncFn()> Service<'_, C, W> {
    async fn execute(
        &self,
        request: &Request,
        disconnected: impl Future<Output = ()>,
        challenge: impl AsyncFnOnce(LoginChallenge) -> bool,
    ) -> Result<Response, Failure> {
        let management = self.management;
        let op = match request {
            Request::Status { .. } => {
                return Ok(Response::Status(Box::new(management.status().await)));
            }
            Request::Pairing | Request::OpenPairing => {
                return management
                    .pairing(matches!(request, Request::OpenPairing))
                    .await
                    .map(Response::Pairing)
                    .map_err(Failure::Pairing);
            }
            Request::Candidates {
                operation_filter,
                device,
                target,
            } => {
                let app = management.app().map_err(Failure::Waiting)?;
                let catalog = Catalog::new(&app);
                let error = |e| Failure::Device(DeviceError::Selection(e));
                match (operation_filter, target) {
                    (Some(Operation::SensorSource), Some(t)) => {
                        catalog
                            .select(&t.device, t.function.as_deref(), Operation::SensorTarget)
                            .map_err(error)?;
                    }
                    (Some(Operation::SensorSource), None) | (_, Some(_)) => {
                        return Err(Failure::InvalidRequest);
                    }
                    _ => {}
                }
                let candidates = match (device, *operation_filter) {
                    (None, op) => catalog.device_candidates(op),
                    (Some(d), Some(op)) => catalog.function_candidates(d, op).map_err(error)?,
                    (Some(_), None) => return Err(Failure::InvalidRequest),
                };
                return Ok(Response::Candidates(candidates));
            }
            Request::List { .. }
            | Request::Show { .. }
            | Request::SetPower { .. }
            | Request::MapRelay { .. }
            | Request::Bind { .. }
            | Request::Unbind { .. } => {
                let app = management.app().map_err(Failure::Waiting)?;
                return device::execute(&app, request)
                    .await
                    .map(Response::Device)
                    .map_err(Failure::Device);
            }
            Request::Login => AuthOperation::Login,
            Request::Check => AuthOperation::Check,
            Request::Logout => AuthOperation::Logout,
        };
        management
            .authenticate(
                self.auth,
                op,
                disconnected,
                challenge,
                &self.credentials_changed,
                &self.wait_for_logout,
            )
            .await
            .map(Response::Auth)
            .map_err(Failure::Auth)
    }
}
