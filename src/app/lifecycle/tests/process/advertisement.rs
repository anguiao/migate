//! DNS-SD assertions and the isolated operational fabric for process tests.

use super::process_support::TIMEOUT;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::time::Instant;

pub(super) const COMMISSIONABLE_SERVICE: &str = "_matterc._udp.local.";
pub(super) const OPERATIONAL_SERVICE: &str = "_matter._tcp.local.";

pub(super) fn commissionable_name(logs: &str) -> String {
    let (_, service) = logs
        .split_once("Registering mDNS service: Commissionable { id: ")
        .unwrap();
    let id: u64 = service.split_once(',').unwrap().0.parse().unwrap();
    format!("{id:016X}")
}

pub(super) fn assert_resolves(instance: &str, service_type: &str, port: u16) {
    let daemon = ServiceDaemon::new().unwrap();
    let events = daemon.browse(service_type).unwrap();
    let fullname = format!("{instance}.{service_type}");
    let deadline = Instant::now() + TIMEOUT;
    let mut resolved_port = None;
    while let Ok(event) = events.recv_deadline(deadline) {
        if let ServiceEvent::ServiceResolved(service) = event
            && service.get_fullname().eq_ignore_ascii_case(&fullname)
        {
            resolved_port = Some(service.get_port());
            break;
        }
    }
    daemon.shutdown().unwrap().recv_timeout(TIMEOUT).unwrap();
    assert_eq!(resolved_port, Some(port), "resolving {fullname}");
}
