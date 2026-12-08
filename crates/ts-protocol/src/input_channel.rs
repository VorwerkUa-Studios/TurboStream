use crate::{ChannelId, PacketFlags, PacketHeader};
use anyhow::Result;
use kcp::Kcp;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::time::{sleep, Duration};

use tokio::sync::mpsc;

/// Wrapper around KCP to handle reliable input over UDP
#[derive(Clone)]
pub struct InputChannel {
    kcp: Arc<Mutex<Kcp<KcpOutput>>>,
}

struct KcpOutput {
    tx: mpsc::UnboundedSender<(Vec<u8>, SocketAddr)>,
    target: SocketAddr,
}

impl std::io::Write for KcpOutput {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // Build TurboUDP packet header
        let header = PacketHeader {
            channel: ChannelId::Control,
            flags: PacketFlags::NONE,
            sequence: 0,
            timestamp_us: 0,
        };
        let mut packet = vec![0u8; PacketHeader::SIZE + buf.len()];
        header.encode(&mut packet).unwrap();
        packet[PacketHeader::SIZE..].copy_from_slice(buf);

        // Send to UDP task
        let _ = self.tx.send((packet, self.target));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl InputChannel {
    pub fn new(tx: mpsc::UnboundedSender<(Vec<u8>, SocketAddr)>, target: SocketAddr, conv_id: u32) -> Self {
        let output = KcpOutput { tx, target };
        let mut kcp = Kcp::new(conv_id, output);
        // Nodelay mode for lowest latency
        kcp.set_nodelay(true, 10, 2, true);
        kcp.set_wndsize(1024, 1024);
        let _ = kcp.set_mtu(1200);

        let kcp = Arc::new(Mutex::new(kcp));

        // Start KCP update loop
        let kcp_clone = kcp.clone();
        tokio::spawn(async move {
            loop {
                let current_time = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u32;

                let mut kcp = kcp_clone.lock().await;
                kcp.update(current_time).unwrap();
                let next_update = kcp.check(current_time);
                drop(kcp);

                let wait_ms = (next_update.saturating_sub(current_time)).max(10);
                sleep(Duration::from_millis(wait_ms as u64)).await;
            }
        });

        Self { kcp }
    }

    /// Feeds incoming UDP payload into KCP
    pub async fn input(&self, buf: &[u8]) -> Result<()> {
        let mut kcp = self.kcp.lock().await;
        kcp.input(buf)?;
        kcp.flush()?;
        Ok(())
    }

    /// Sends a reliable message
    pub async fn send(&self, msg: &[u8]) -> Result<()> {
        let mut kcp = self.kcp.lock().await;
        kcp.send(msg)?;
        kcp.flush()?;
        Ok(())
    }

    /// Receives a reliable message (returns None if no complete message is available)
    pub async fn recv(&self) -> Result<Option<Vec<u8>>> {
        let mut kcp = self.kcp.lock().await;
        let size = match kcp.peeksize() {
            Ok(s) => s,
            Err(_) => return Ok(None),
        };

        let mut buf = vec![0u8; size];
        kcp.recv(&mut buf)?;
        Ok(Some(buf))
    }
}
