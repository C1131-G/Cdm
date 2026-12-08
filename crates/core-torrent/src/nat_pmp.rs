//! Minimal RFC 6886 TCP/UDP port mapping client used when a router offers NAT-PMP but not UPnP.

use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::UdpSocket;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    pub internal_port: u16,
    pub external_port: u16,
    pub lifetime_secs: u32,
    pub epoch_secs: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("NAT-PMP lifetime must be nonzero")]
    InvalidLifetime,
    #[error("NAT-PMP protocol must be TCP or UDP")]
    InvalidProtocol,
    #[error("NAT-PMP router returned result code {0}")]
    Router(u16),
    #[error("invalid NAT-PMP response")]
    InvalidResponse,
    #[error("NAT-PMP I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("NAT-PMP timed out")]
    Timeout,
}

#[derive(Debug, Clone)]
pub struct NatPmpClient {
    gateway: SocketAddr,
    timeout: Duration,
}

impl NatPmpClient {
    pub fn new(gateway: SocketAddr, timeout: Duration) -> Self {
        Self { gateway, timeout }
    }

    pub async fn map_tcp(
        &self,
        internal: u16,
        external: u16,
        lifetime_secs: u32,
    ) -> Result<Mapping, Error> {
        self.map(2, 130, internal, external, lifetime_secs).await
    }

    pub async fn map_udp(
        &self,
        internal: u16,
        external: u16,
        lifetime_secs: u32,
    ) -> Result<Mapping, Error> {
        self.map(1, 129, internal, external, lifetime_secs).await
    }

    async fn map(
        &self,
        opcode: u8,
        response_opcode: u8,
        internal: u16,
        external: u16,
        lifetime: u32,
    ) -> Result<Mapping, Error> {
        if lifetime == 0 {
            return Err(Error::InvalidLifetime);
        }
        if internal == 0 || !self.gateway.is_ipv4() {
            return Err(Error::InvalidProtocol);
        }
        let bind = if self.gateway.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(bind).await?;
        socket.connect(self.gateway).await?;
        let mut packet = [0_u8; 12];
        packet[0] = 0;
        packet[1] = opcode;
        packet[4..6].copy_from_slice(&internal.to_be_bytes());
        packet[6..8].copy_from_slice(&external.to_be_bytes());
        packet[8..12].copy_from_slice(&lifetime.to_be_bytes());
        socket.send(&packet).await?;
        let mut response = [0_u8; 64];
        let count = tokio::time::timeout(self.timeout, socket.recv(&mut response))
            .await
            .map_err(|_| Error::Timeout)??;
        let r = &response[..count];
        if r.len() < 16 || r[0] != 0 || r[1] != response_opcode {
            return Err(Error::InvalidResponse);
        }
        let result = u16::from_be_bytes([r[2], r[3]]);
        if result != 0 {
            return Err(Error::Router(result));
        }
        let mapped = Mapping {
            epoch_secs: u32::from_be_bytes(r[4..8].try_into().map_err(|_| Error::InvalidResponse)?),
            internal_port: u16::from_be_bytes(
                r[8..10].try_into().map_err(|_| Error::InvalidResponse)?,
            ),
            external_port: u16::from_be_bytes(
                r[10..12].try_into().map_err(|_| Error::InvalidResponse)?,
            ),
            lifetime_secs: u32::from_be_bytes(
                r[12..16].try_into().map_err(|_| Error::InvalidResponse)?,
            ),
        };
        if mapped.internal_port != internal {
            return Err(Error::InvalidResponse);
        }
        Ok(mapped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UdpSocket;

    #[tokio::test]
    async fn maps_tcp_port_against_a_local_router_mock() {
        let router = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = router.local_addr().unwrap();
        let mock = tokio::spawn(async move {
            let mut request = [0_u8; 16];
            let (n, peer) = router.recv_from(&mut request).await.unwrap();
            assert_eq!(
                &request[..n],
                &[0, 2, 0, 0, 0x1a, 0xe1, 0x1a, 0xe1, 0, 0, 0x0e, 0x10]
            );
            let mut response = [0_u8; 16];
            response[1] = 130;
            response[7] = 7;
            response[8..10].copy_from_slice(&6881_u16.to_be_bytes());
            response[10..12].copy_from_slice(&6881_u16.to_be_bytes());
            response[12..16].copy_from_slice(&3600_u32.to_be_bytes());
            router.send_to(&response, peer).await.unwrap();
        });
        let mapped = NatPmpClient::new(addr, Duration::from_secs(1))
            .map_tcp(6881, 6881, 3600)
            .await
            .unwrap();
        mock.await.unwrap();
        assert_eq!(
            mapped,
            Mapping {
                internal_port: 6881,
                external_port: 6881,
                lifetime_secs: 3600,
                epoch_secs: 7
            }
        );
    }

    #[tokio::test]
    async fn reports_router_errors_and_rejects_invalid_values() {
        assert!(matches!(
            NatPmpClient::new("127.0.0.1:5351".parse().unwrap(), Duration::from_millis(1))
                .map_udp(0, 1, 2)
                .await,
            Err(Error::InvalidProtocol)
        ));
        assert!(matches!(
            NatPmpClient::new("127.0.0.1:5351".parse().unwrap(), Duration::from_millis(1))
                .map_tcp(1, 1, 0)
                .await,
            Err(Error::InvalidLifetime)
        ));
    }
}
