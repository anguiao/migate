use super::Management;
use crate::{
    storage::RecoveryStop,
    xiaomi::{
        auth::{AuthReport, AuthenticationState, BridgeAuth, CertificateUpdate, FailureReason},
        certificate::CertificateStatus,
    },
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountStatus {
    pub account: Option<Account>,
    pub recovery_stop: Option<Recovery>,
    pub mijia: Session,
    pub ha: Session,
    pub certificate: Option<Certificate>,
    pub maintenance: Maintenance,
    pub login_failure: Option<LoginIssue>,
    pub completed_at: i64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub uid: String,
    pub region: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Recovery {
    Rejected,
    VerificationRequired,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Session {
    NotSignedIn,
    Checking,
    Restoring,
    Refreshing,
    Authenticated,
    SignInRequired(Reason),
    Unavailable(Reason),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Certificate {
    pub not_before: i64,
    pub not_after: i64,
    pub renewal_at: i64,
    pub status: Validity,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Validity {
    NotYetValid,
    Valid,
    RenewalDue,
    Expired,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Maintenance {
    NotNeeded,
    Updated,
    Failed(Reason),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoginIssue {
    pub stage: String,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Reason {
    DifferentAccount,
    VerificationRequired(String),
    Other(String),
}

impl From<&FailureReason> for Reason {
    fn from(reason: &FailureReason) -> Self {
        match reason {
            FailureReason::DifferentScannedAccount => Self::DifferentAccount,
            value if value.requires_verification() => Self::VerificationRequired(value.to_string()),
            value => Self::Other(value.to_string()),
        }
    }
}

impl From<&AuthenticationState> for Session {
    fn from(state: &AuthenticationState) -> Self {
        match state {
            AuthenticationState::NotSignedIn => Self::NotSignedIn,
            AuthenticationState::Checking => Self::Checking,
            AuthenticationState::Restoring => Self::Restoring,
            AuthenticationState::Refreshing => Self::Refreshing,
            AuthenticationState::Authenticated => Self::Authenticated,
            AuthenticationState::SignInRequired(reason) => Self::SignInRequired(reason.into()),
            AuthenticationState::Unavailable(reason) => Self::Unavailable(reason.into()),
        }
    }
}

impl AccountStatus {
    pub(super) fn at(report: &AuthReport, now: i64) -> Self {
        Self::capture(report, report.certificate.map(|c| c.status(now)))
    }
    pub(super) fn capture(report: &AuthReport, status: Option<CertificateStatus>) -> Self {
        Self {
            account: report.account.as_ref().map(|a| Account {
                uid: a.uid.clone(),
                region: a.region.clone(),
            }),
            recovery_stop: report.recovery_stop.map(|stop| match stop {
                RecoveryStop::Rejected => Recovery::Rejected,
                RecoveryStop::VerificationRequired => Recovery::VerificationRequired,
            }),
            mijia: (&report.mijia).into(),
            ha: (&report.ha).into(),
            certificate: report
                .certificate
                .zip(status)
                .map(|(c, status)| Certificate {
                    not_before: c.not_before,
                    not_after: c.not_after,
                    renewal_at: c.renewal_at(),
                    status: match status {
                        CertificateStatus::Valid => Validity::Valid,
                        CertificateStatus::NotYetValid => Validity::NotYetValid,
                        CertificateStatus::RenewalDue => Validity::RenewalDue,
                        CertificateStatus::Expired => Validity::Expired,
                    },
                }),
            maintenance: match &report.certificate_update {
                CertificateUpdate::NotNeeded => Maintenance::NotNeeded,
                CertificateUpdate::Updated => Maintenance::Updated,
                CertificateUpdate::Failed(reason) => Maintenance::Failed(reason.into()),
            },
            login_failure: report.login_failure.as_ref().map(|issue| LoginIssue {
                stage: issue.stage.into(),
                reason: (&issue.reason).into(),
            }),
            completed_at: report.completed_at(),
        }
    }
}

pub(super) fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

impl Management {
    pub(super) fn replace(&self, report: AuthReport) {
        let changed = match &mut *self.report.borrow_mut() {
            BridgeAuth::CorruptCredentials => true,
            BridgeAuth::Report(old) => {
                old.set_completed_at(report.completed_at());
                **old != report
            }
        };
        if changed {
            self.report.replace(report.into());
            self.log();
        }
    }

    pub(crate) fn log(&self) {
        let state = self.report.borrow();
        let BridgeAuth::Report(report) = &*state else {
            log::error!(
                "Local Xiaomi credentials are corrupt. Device connections and Matter are paused."
            );
            return;
        };
        let status = AccountStatus::at(report, now());
        if let Some(account) = status.account {
            log::info!("Xiaomi account: {} ({})", account.uid, account.region);
        } else {
            log::info!("Xiaomi account: not signed in");
        }
        for (name, session) in [("Mijia session", status.mijia), ("HA OAuth", status.ha)] {
            match session {
                Session::Unavailable(_) | Session::SignInRequired(_) => {
                    log::warn!("{name}: {session:?}")
                }
                _ => log::info!("{name}: {session:?}"),
            }
        }
        if let Some(reason) = status.recovery_stop {
            log::warn!("Account recovery stopped: {reason:?}");
        }
        if let Some(issue) = status.login_failure {
            log::warn!("Login failed during {}: {:?}", issue.stage, issue.reason);
        }
        if let Some(certificate) = status.certificate {
            log::info!("Gateway certificate: {:?}", certificate.status);
        }
        if let Maintenance::Failed(reason) = status.maintenance {
            log::warn!("Gateway certificate update failed: {reason:?}");
        }
    }
}
