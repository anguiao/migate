use super::{Report, Terminal, clean, list::reason, qr, timestamp};
use crate::management::bridge::*;

fn operation(op: AuthOperation) -> &'static str {
    match op {
        AuthOperation::Login => "login",
        AuthOperation::Check => "check",
        AuthOperation::Logout => "logout",
    }
}
fn failure(r: &Reason) -> String {
    match r {
        Reason::DifferentAccount => "Different Xiaomi account scanned".into(),
        Reason::VerificationRequired(s) => format!("Verification required: {s}"),
        Reason::Other(s) => s.clone(),
    }
}
fn session(value: &Session) -> (String, &'static str) {
    match value {
        Session::NotSignedIn => ("Not signed in".into(), "33"),
        Session::Checking => ("Checking".into(), "33"),
        Session::Restoring => ("Restoring".into(), "33"),
        Session::Refreshing => ("Refreshing".into(), "33"),
        Session::Authenticated => ("Authenticated".into(), "32"),
        Session::SignInRequired(r) => (format!("Sign-in required: {}", failure(r)), "31"),
        Session::Unavailable(r) => (format!("Unavailable: {}", failure(r)), "31"),
    }
}
fn window(w: Window) -> String {
    match w {
        Window::Paired => "Paired".into(),
        Window::Closed => "Unpaired · Window closed".into(),
        Window::Basic { remaining_seconds } => {
            format!("Basic window open · {remaining_seconds}s remaining")
        }
        Window::Administrator { remaining_seconds } => format!(
            "Administrator window open · {remaining_seconds}s remaining · Use the administrator code"
        ),
    }
}
impl Report<'_> {
    fn account(&mut self, a: &AccountStatus, verbose: bool) {
        self.field(
            "Xiaomi account",
            a.account.as_ref().map_or_else(
                || "Not signed in".into(),
                |id| format!("{} ({})", id.uid, id.region),
            ),
        );
        for (label, value) in [("Mijia session", &a.mijia), ("HA OAuth", &a.ha)] {
            let (text, color) = session(value);
            self.colored(label, text, Some(color));
        }
        if !verbose {
            return;
        }
        self.field("Checked", timestamp(a.completed_at));
        if let Some(r) = &a.recovery_stop {
            self.colored(
                "Recovery stopped",
                match r {
                    Recovery::Rejected => "Credentials rejected",
                    Recovery::VerificationRequired => "Verification required",
                },
                Some("31"),
            );
        }
        if let Some(issue) = &a.login_failure {
            self.colored(
                "Login failure",
                format!("{} · {}", issue.stage, failure(&issue.reason)),
                Some("31"),
            );
        }
        if let Some(c) = &a.certificate {
            let state = match c.status {
                Validity::NotYetValid => "Not yet valid",
                Validity::Valid => "Valid",
                Validity::RenewalDue => "Renewal due",
                Validity::Expired => "Expired",
            };
            self.field("Hub certificate", state);
            self.field(
                "Validity",
                format!("{} to {}", timestamp(c.not_before), timestamp(c.not_after)),
            );
            self.field("Renewal", timestamp(c.renewal_at));
        } else {
            self.field("Hub certificate", "None")
        }
        match &a.maintenance {
            Maintenance::NotNeeded => self.field("Cert. update", "Not needed"),
            Maintenance::Updated => self.field("Cert. update", "Updated"),
            Maintenance::Failed(r) => self.colored(
                "Cert. update",
                format!("Failed: {}", failure(r)),
                Some("31"),
            ),
        }
    }
}

impl Terminal {
    pub(crate) fn phase(&self, p: Phase) -> String {
        match p {
            Phase::CorruptCredentials => format!(
                "Local Xiaomi credentials are corrupt. Run {} first.",
                self.command("auth logout")
            ),
            Phase::WaitingForLogin => {
                format!("Waiting for login. Run {}.", self.command("auth login"))
            }
            Phase::WaitingForHome => "Waiting for home confirmation. Retry later.".into(),
            Phase::PreparingDevices => "Preparing devices. Retry later.".into(),
            Phase::InitialReads => "Waiting for initial device readings. Retry later.".into(),
            Phase::StartingMatter => "Starting Matter. Retry later.".into(),
            Phase::RebuildingMatter => "Rebuilding Matter. Retry later.".into(),
            Phase::Running => "Running".into(),
        }
    }
    pub(crate) fn welcome(&self, s: &Status) -> String {
        let mut text = format!(
            "MiGate {} · {}",
            clean(&s.version),
            self.paint("32", "Connected")
        );
        if s.phase != Phase::Running {
            text.push_str(&format!(" · {}", self.phase(s.phase)))
        }
        if let Some(c) = &s.counts {
            text.push_str(&format!(
                " · {} devices · {} with issues",
                c.total, c.issues
            ))
        }
        text + "\nType help for commands."
    }
    pub(crate) fn status(&self, s: &Status, verbose: bool) -> String {
        let mut r = Report::new(self);
        let secs = s.uptime_seconds;
        r.heading(format!(
            "MiGate {} · Up {}h {}m {}s",
            s.version,
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        ));
        r.field("Data directory", s.data_dir.display());
        let color = match s.phase {
            Phase::Running => "32",
            Phase::CorruptCredentials => "31",
            _ => "33",
        };
        r.colored("Phase", self.phase(s.phase), Some(color));
        if let Some(op) = s.active_auth {
            r.field("Auth in progress", operation(op))
        }
        if let Some(account) = &s.auth {
            r.account(account, verbose)
        } else {
            r.field("Xiaomi account", "Unknown · Mijia and HA OAuth paused")
        }
        if let Some(a) = &s.adapter {
            match &a.gateway {
                Gateway::Connected(id) => {
                    r.colored("Primary hub", format!("Connected · {id}"), Some("32"))
                }
                Gateway::Connecting(id) => {
                    r.colored("Primary hub", format!("Connecting · {id}"), Some("33"))
                }
                Gateway::Discovering => r.colored("Primary hub", "Discovering", Some("33")),
                Gateway::Unavailable(msg) => {
                    r.colored("Primary hub", format!("Unavailable · {msg}"), Some("31"))
                }
            }
            if let Some(msg) = &a.catalog_problem {
                r.colored("Catalog sync", msg, Some("31"))
            } else if verbose {
                r.field("Catalog sync", "No reported problem")
            }
            if verbose {
                let priority = match a.priority {
                    Priority::LocalFirst => "Hub first",
                    Priority::CloudFirst => "Cloud first",
                };
                r.field(
                    "Routing",
                    format!(
                        "{priority} · Hub {}",
                        if a.local_connected {
                            "connected"
                        } else {
                            "disconnected"
                        }
                    ),
                );
                if let Some(reason) = &a.last_switch_reason {
                    r.field("Last switch", reason)
                }
            }
        } else {
            r.field("Primary hub", "Waiting")
        }
        r.field(
            "Matter",
            match s.listening_port {
                Some(port) => format!("Running · Listening on {port}"),
                None => format!("Not listening · Configured port {}", s.configured_port),
            },
        );
        if s.listening_port
            .is_some_and(|port| port != s.configured_port)
        {
            r.field("Configured port", s.configured_port)
        }
        r.field(
            "Pairing",
            s.pairing.map_or_else(|| "Unknown".into(), window),
        );
        if let Some(c) = &s.configuration {
            if verbose {
                r.field("Root version", c.root_version);
                r.field("Pending changes", if c.pending { "Yes" } else { "No" })
            }
            if let Some(problem) = &c.failure {
                r.colored("Apply failure", problem, Some("31"))
            }
        }
        if let Some(c) = &s.counts {
            r.field(
                "Devices",
                format!(
                    "{} total · {} Available · {} Unavailable · {} Initializing",
                    c.total, c.available, c.unavailable, c.initializing
                ),
            );
            r.field(
                "Without instance",
                format!("{} Pending · {} Not published", c.pending, c.not_published),
            );
            r.field("With issues", c.issues);
        } else {
            r.field("Devices", "Waiting")
        }
        let hint = format!(
            "For all device issues, run {}",
            self.command("list --issues")
        );
        for issue in &s.issues {
            let text = clean(format!(
                "  {}  {} · {}",
                issue.did,
                issue.name,
                issue
                    .reasons
                    .iter()
                    .map(reason)
                    .collect::<Vec<_>>()
                    .join(" · ")
            ));
            let rows = r.height(&text);
            if self.height != 0 && r.rows + rows + r.height(&hint) + 1 > self.height {
                r.lines.push(hint);
                break;
            }
            r.rows += rows;
            r.lines.push(text)
        }
        r.finish()
    }

    pub(crate) fn auth(&self, a: &AuthOutcome) -> String {
        match a {
            AuthOutcome::LoggedOut => format!(
                "Signed out. Matter pairing retained. Run {} to sign in.",
                self.command("auth login")
            ),
            AuthOutcome::Report(a) => self.auth_report(a),
        }
    }
    fn auth_report(&self, a: &AccountStatus) -> String {
        let mut r = Report::new(self);
        r.account(a, true);
        if matches!(a.mijia, Session::NotSignedIn | Session::SignInRequired(_))
            || matches!(a.ha, Session::SignInRequired(_))
        {
            r.field("Next", self.command("auth login"))
        }
        r.finish()
    }
    pub(crate) fn auth_error(&self, e: &AuthFailure) -> String {
        self.error(&match e {
            AuthFailure::Busy(op) => format!("Authentication busy: {} in progress", operation(*op)),
            AuthFailure::Cancelled => "Authentication cancelled".into(),
            AuthFailure::CorruptCredentials => self.phase(Phase::CorruptCredentials),
            AuthFailure::Incomplete(a) => {
                return format!(
                    "{}\n{}",
                    self.error("Authentication incomplete"),
                    self.auth_report(a)
                );
            }
            AuthFailure::Service { stage, reason } => {
                format!("Authentication failed during {stage}: {}", failure(reason))
            }
        })
    }
    fn qr(&self, payload: &str) -> String {
        match qr::render(payload) {
            Ok(code) => self.paint("97;40", &code),
            Err(_) => "QR data too long. Use the text below.".into(),
        }
    }
    pub(crate) fn login(&self, c: &LoginChallenge) -> String {
        format!(
            "Scan with Xiaomi Home · {}s remaining\n{}\n{}",
            c.remaining_seconds,
            self.qr(&c.url),
            clean(&c.url)
        )
    }
    pub(crate) fn pairing(&self, p: &Pairing) -> String {
        let mut lines = vec![window(p.window)];
        match p.window {
            Window::Closed => lines.push(format!(
                "Run {} to open a pairing window.",
                self.command("pairing open")
            )),
            Window::Basic { .. } => {
                if let Some(qr) = &p.qr_payload {
                    lines.push(self.qr(qr));
                    lines.push(clean(qr))
                }
                if let Some(code) = &p.manual_code {
                    lines.push(format!("Manual pairing code: {}", clean(code)))
                }
            }
            _ => {}
        }
        lines.join("\n")
    }
    pub(crate) fn pairing_error(&self, e: &PairingFailure) -> String {
        self.error(&match e {
            PairingFailure::Waiting(phase) => self.phase(*phase),
            PairingFailure::Matter(reason) => format!("Matter pairing failed: {reason}"),
        })
    }
}
