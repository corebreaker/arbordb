//! The durations, the times and the addresses of the standard library, as [`AValue`] and [`AData`]:
//! each is stored as a scalar of its own type.
//!
//! - A `Duration` and a `SystemTime` are no duration and no instant of `jiff`: neither loads as the other.
//! - A time is stored whatever its year is. It loads where the platform holds it: Windows goes from the year 1601 to
//!   about 30 000, and counts by 100 nanoseconds.
//! - An `IpAddr` is stored as the address that it holds, an `Ipv4Addr` or an `Ipv6Addr`, and loads from either: so a
//!   field that takes the one may take both later, and load the values stored before. So does a `SocketAddr`.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6},
    time::{Duration, SystemTime},
};

use super::{
    definition::AData,
    leaf::{Leaf, LeafMut},
    value::{mismatch, mismatch_owned, scalar_adata, scalar_value, AValue},
    NodeEncoder,
    Scalar,
};

use crate::{
    access::{Reader, Writer},
    error::{AdbError, AdbResult},
    path::VPath,
    time::{nanos_since_epoch, system_time, system_time_text},
};

scalar_value!(Duration, StdDuration, "std_duration", forget);
scalar_value!(Ipv4Addr, Ipv4Addr, "ipv4_addr", forget);
scalar_value!(Ipv6Addr, Ipv6Addr, "ipv6_addr", forget);
scalar_value!(SocketAddrV4, SocketAddrV4, "socket_addr_v4", forget);

impl AValue for SystemTime {
    fn to_scalar(&self) -> Scalar {
        Scalar::SystemTime(nanos_since_epoch(*self))
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        let Scalar::SystemTime(nanos) = scalar else {
            return Err(mismatch("system_time", scalar));
        };

        system_time(*nanos).ok_or_else(|| {
            AdbError::Conversion(format!(
                "this platform has no `SystemTime` for {}",
                system_time_text(*nanos)
            ))
        })
    }
}

impl AValue for SocketAddrV6 {
    fn to_scalar(&self) -> Scalar {
        Scalar::SocketAddrV6(Box::new(*self))
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::SocketAddrV6(addr) => Ok(**addr),
            other => Err(mismatch("socket_addr_v6", other)),
        }
    }
}

impl AValue for IpAddr {
    fn to_scalar(&self) -> Scalar {
        match self {
            Self::V4(addr) => addr.to_scalar(),
            Self::V6(addr) => addr.to_scalar(),
        }
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::Ipv4Addr(addr) => Ok(Self::V4(*addr)),
            Scalar::Ipv6Addr(addr) => Ok(Self::V6(*addr)),
            other => Err(mismatch("ip_addr", other)),
        }
    }
}

impl AValue for SocketAddr {
    fn to_scalar(&self) -> Scalar {
        match self {
            Self::V4(addr) => addr.to_scalar(),
            Self::V6(addr) => addr.to_scalar(),
        }
    }

    fn from_scalar(scalar: &Scalar) -> AdbResult<Self> {
        match scalar {
            Scalar::SocketAddrV4(addr) => Ok(Self::V4(*addr)),
            Scalar::SocketAddrV6(addr) => Ok(Self::V6(**addr)),
            other => Err(mismatch("socket_addr", other)),
        }
    }
}

scalar_adata!(Duration);
scalar_adata!(SystemTime);
scalar_adata!(IpAddr);
scalar_adata!(Ipv4Addr);
scalar_adata!(Ipv6Addr);
scalar_adata!(SocketAddr);
scalar_adata!(SocketAddrV4);
scalar_adata!(SocketAddrV6);
