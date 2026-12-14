use super::support::group_record;
use super::*;
use std::cell::Cell;

// Resolving both lights can narrow the group's temperature range and replace
// its initial function. Capture versions and control handles only after that.
async fn wait_for_group_pair(c: &Control) {
    until(|| {
        c.context
            .graph
            .borrow()
            .rules
            .get("group-1")
            .is_some_and(|rule| rule.members.len() == 2)
    })
    .await;
}

fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind(std::net::SocketAddrV6::new(
        std::net::Ipv6Addr::UNSPECIFIED,
        0,
        0,
        0,
    ))
    .unwrap()
    .local_addr()
    .unwrap()
    .port()
}

fn runtime_socket_live(port: u16) -> bool {
    std::net::UdpSocket::bind(std::net::SocketAddrV6::new(
        std::net::Ipv6Addr::UNSPECIFIED,
        port,
        0,
        0,
    ))
    .is_err()
}

mod admission;
mod persistence;
mod physical_control;
mod runtime;
mod virtual_control;
