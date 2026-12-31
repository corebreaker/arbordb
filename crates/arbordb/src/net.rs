//! The addresses of sockets in the parts that storage and the index keys hold, and in the text that an export, Serde
//! and the key of a map write.
//!
//! The parts of an address go in the order in which two of them compare: its IP address, its port,
//! then the flow information and the scope that one of IPv6 has.
//!
//! What the standard library prints for such an address leaves its flow information out.
//! Two of them that differ by it alone would so have one text, and be one key:
//! it follows here what that library prints, unless it is zero, as in `[::1]:80?flowinfo=7`.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6};

use crate::{codec::Reader, error::AdbResult};

/// What comes between what the standard library prints of an address and its flow information.
const FLOWINFO: &str = "?flowinfo=";

/// The bytes that the parts of an IPv4 address of a socket take.
pub(crate) const SOCKET_ADDR_V4_LEN: usize = 6;

/// The bytes that the parts of an IPv6 address of a socket take.
pub(crate) const SOCKET_ADDR_V6_LEN: usize = 26;

/// Appends the parts of `addr`.
pub(crate) fn put_socket_addr_v4(buf: &mut Vec<u8>, addr: SocketAddrV4) {
    buf.extend_from_slice(&addr.ip().octets());
    buf.extend_from_slice(&addr.port().to_be_bytes());
}

/// Appends the parts of `addr`.
pub(crate) fn put_socket_addr_v6(buf: &mut Vec<u8>, addr: &SocketAddrV6) {
    buf.extend_from_slice(&addr.ip().octets());
    buf.extend_from_slice(&addr.port().to_be_bytes());
    buf.extend_from_slice(&addr.flowinfo().to_be_bytes());
    buf.extend_from_slice(&addr.scope_id().to_be_bytes());
}

/// Decodes an address from its parts.
pub(crate) fn decode_socket_addr_v4(r: &mut Reader<'_>) -> AdbResult<SocketAddrV4> {
    let ip = Ipv4Addr::from(r.array::<4>()?);
    let port = u16::from_be_bytes(r.array()?);

    Ok(SocketAddrV4::new(ip, port))
}

/// Decodes an address from its parts.
pub(crate) fn decode_socket_addr_v6(r: &mut Reader<'_>) -> AdbResult<SocketAddrV6> {
    let ip = Ipv6Addr::from(r.array::<16>()?);
    let port = u16::from_be_bytes(r.array()?);
    let (flowinfo, scope_id) = (r.u32()?, r.u32()?);

    Ok(SocketAddrV6::new(ip, port, flowinfo, scope_id))
}

/// The text of `addr`, which no other address has.
pub(crate) fn socket_addr_v6_text(addr: &SocketAddrV6) -> String {
    match addr.flowinfo() {
        0 => addr.to_string(),
        flowinfo => format!("{addr}{FLOWINFO}{flowinfo}"),
    }
}

/// The address that `text` reads as, if any, whether it is the [text](socket_addr_v6_text) of that one or not.
pub(crate) fn parse_socket_addr_v6(text: &str) -> Option<SocketAddrV6> {
    let (printed, flowinfo) = text.split_once(FLOWINFO).unwrap_or((text, "0"));

    let mut addr: SocketAddrV6 = printed.parse().ok()?;
    addr.set_flowinfo(flowinfo.parse().ok()?);

    Some(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ipv6_address_of_a_socket_reads_back_from_its_text_whatever_its_parts() {
        let ip = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 1);

        for (addr, text) in [
            (SocketAddrV6::new(ip, 80, 0, 0), "[fe80::1]:80"),
            (SocketAddrV6::new(ip, 0, 0, 3), "[fe80::1%3]:0"),
            (SocketAddrV6::new(ip, 80, 7, 0), "[fe80::1]:80?flowinfo=7"),
            (
                SocketAddrV6::new(ip, u16::MAX, u32::MAX, u32::MAX),
                "[fe80::1%4294967295]:65535?flowinfo=4294967295",
            ),
        ] {
            assert_eq!(socket_addr_v6_text(&addr), text);
            assert_eq!(parse_socket_addr_v6(text), Some(addr));
        }

        for text in [
            "",
            "fe80::1",
            "127.0.0.1:80",
            "?flowinfo=7",
            "[fe80::1]:80?flowinfo=",
            "[fe80::1]:80?flowinfo=-7",
            "[fe80::1]:80?flowinfo=7?flowinfo=7",
            "[fe80::1]:80?scope=7",
        ] {
            assert_eq!(parse_socket_addr_v6(text), None, "{text:?}");
        }
    }

    #[test]
    fn an_address_of_a_socket_takes_as_many_bytes_as_its_parts() {
        let mut v4 = Vec::new();
        put_socket_addr_v4(&mut v4, SocketAddrV4::new(Ipv4Addr::LOCALHOST, 80));
        assert_eq!(v4.len(), SOCKET_ADDR_V4_LEN);

        let mut v6 = Vec::new();
        put_socket_addr_v6(&mut v6, &SocketAddrV6::new(Ipv6Addr::LOCALHOST, 80, 7, 3));
        assert_eq!(v6.len(), SOCKET_ADDR_V6_LEN);
    }
}
