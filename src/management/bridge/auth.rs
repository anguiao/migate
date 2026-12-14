use super::{AccountStatus, Management, Reason};
use crate::xiaomi::auth::{AuthError, AuthService, FailureReason};
use futures_lite::future;
use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum AuthOperation {
    Login,
    Check,
    Logout,
}

#[derive(Serialize, Deserialize)]
pub struct LoginChallenge {
    pub url: String,
    pub remaining_seconds: u64,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum AuthOutcome {
    Report(Box<AccountStatus>),
    LoggedOut,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum AuthFailure {
    Busy(AuthOperation),
    Cancelled,
    CorruptCredentials,
    Incomplete(Box<AccountStatus>),
    Service { stage: String, reason: Reason },
}

impl AuthFailure {
    fn service(stage: &str, error: AuthError) -> Self {
        let reason = match error {
            AuthError::LoginStep { stage, source } => return Self::service(stage, *source),
            AuthError::Account(error) => Reason::from(&FailureReason::Account(error)),
            AuthError::Failure(reason) => Reason::from(&reason),
            other => Reason::Other(other.to_string()),
        };
        Self::Service {
            stage: stage.into(),
            reason,
        }
    }
}

struct Active<'a>(&'a Cell<Option<AuthOperation>>);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

impl Management {
    /// Keep polling until completion, including after a client disconnects.
    /// Only the initiating client receives the challenge. A failed delivery
    /// cancels the attempt before the credential exchange.
    pub(crate) async fn authenticate(
        &self,
        service: &AuthService,
        operation: AuthOperation,
        disconnected: impl Future<Output = ()>,
        challenge: impl AsyncFnOnce(LoginChallenge) -> bool,
        credentials_changed: impl Fn(),
        wait_for_logout: impl AsyncFnOnce(),
    ) -> Result<AuthOutcome, AuthFailure> {
        if let Some(active) = self.active.get() {
            return Err(AuthFailure::Busy(active));
        }
        if operation != AuthOperation::Logout && self.credentials_corrupt() {
            return Err(AuthFailure::CorruptCredentials);
        }
        self.active.set(Some(operation));
        let _active = Active(&self.active);
        let report = match operation {
            AuthOperation::Logout => {
                service
                    .logout()
                    .map_err(|e| AuthFailure::service("logout", e))?;
                credentials_changed();
                wait_for_logout().await;
                return Ok(AuthOutcome::LoggedOut);
            }
            AuthOperation::Check => {
                let result = service.check().await;
                credentials_changed();
                result.map_err(|e| AuthFailure::service("credential check", e))?
            }
            AuthOperation::Login => {
                let committed = Cell::new(false);
                let cancel = async {
                    disconnected.await;
                    if committed.get() {
                        return future::pending().await;
                    }
                    Err(AuthFailure::Cancelled)
                };
                let login = async {
                    let attempt = service
                        .begin_login()
                        .await
                        .map_err(|e| AuthFailure::service("QR request", e))?;
                    if !challenge(LoginChallenge {
                        url: attempt.login_url().into(),
                        remaining_seconds: attempt.remaining().as_secs(),
                    })
                    .await
                    {
                        return Err(AuthFailure::Cancelled);
                    }
                    let result = service
                        .complete_login_with_commit(attempt, || {
                            committed.set(true);
                            credentials_changed();
                        })
                        .await;
                    if committed.get() {
                        credentials_changed();
                    }
                    result.map_err(|e| AuthFailure::service("credential preparation", e))
                };
                future::or(cancel, login).await?
            }
        };
        let status = Box::new(AccountStatus::at(&report, report.completed_at()));
        let success = report.is_success();
        self.replace(report);
        if success {
            Ok(AuthOutcome::Report(status))
        } else {
            Err(AuthFailure::Incomplete(status))
        }
    }
}
