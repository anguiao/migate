use super::{Device, Issue};
use crate::xiaomi::adapter::CommunicationStatus;

impl Device {
    pub(super) fn issue(&mut self, issue: Issue) {
        if !self.issues.contains(&issue) {
            self.issues.push(issue);
        }
    }

    pub(super) fn collect_issues(&mut self, d: &CommunicationStatus) {
        if let Some(reason) = &d.sync_limited_reason {
            self.issue(Issue::Sync(reason.clone()));
        }
        if let Some(reason) = &d.battery_problem {
            self.issue(Issue::Battery(reason.clone()));
        }
        if let Some(reason) = d
            .shared_feedback
            .as_ref()
            .and_then(|shared| shared.read_problem.as_ref())
        {
            self.issue(Issue::Read(reason.clone()));
        }
        for f in &d.functions {
            if let Some(reason) = &f.sync_limited_reason {
                self.issue(Issue::Sync(reason.clone()));
            }
            for reason in f
                .read_problem
                .iter()
                .chain(f.properties.iter().filter_map(|p| p.read_problem.as_ref()))
            {
                self.issue(Issue::Read(reason.clone()));
            }
            for sub in f
                .subscriptions
                .iter()
                .chain(f.properties.iter().flat_map(|p| &p.subscriptions))
            {
                if let Some(reason) = &sub.problem {
                    self.issue(Issue::Sync(reason.clone()));
                }
            }
        }
    }
}
