pub mod audio_channel;
pub mod codec;
pub mod config;
pub mod crypto;
pub mod input_channel;
pub mod packet;
pub mod session;
pub mod video_channel;

// Re-export common types
pub use config::{
    clamp_nearest_fps, client_config_dir, client_config_path, host_config_dir, host_config_path,
    load_client_config, load_host_config, recommended_bitrate_mbps, save_client_config,
    save_host_config, ClientConfig, HardwareTier, HostConfig, PairedClientRecord, PresetSpec,
    QualityPreset, ResolutionMode, SavedHostProfile, VideoCodec, MAX_BITRATE_MBPS, MAX_FPS,
    MAX_RESOLUTION_HEIGHT, MAX_RESOLUTION_WIDTH, MIN_BITRATE_MBPS, MIN_FPS,
    MIN_RESOLUTION_HEIGHT, MIN_RESOLUTION_WIDTH, STANDARD_FPS_OPTIONS,
};
pub use crypto::{generate_secret_token, SessionCipher};
pub use input_channel::InputChannel;
pub use packet::{
    ChannelId, Handshake, HostControlCommand, InputEvent, PacketFlags, PacketHeader,
};
pub use session::{
    client_handshake, client_pair_with_pin, host_handshake, ActivePairingPin, HandshakeAuth,
    HandshakeChallenge, HandshakeMode, HandshakeRequest, HandshakeResponse, HostAuthProvider,
    HostHandshakeOutcome, StreamNegotiation, HANDSHAKE_MAGIC, PROTOCOL_VERSION,
};

/// Create and bind a non-blocking UDP socket with enlarged 4 MB kernel send/receive buffers
/// so IDR keyframe bursts never overflow the OS socket queue under Tailscale/Wi-Fi jitter.
pub fn bind_tuned_udp_socket(bind_ip: &str, port: u16) -> anyhow::Result<tokio::net::UdpSocket> {
    let addr: std::net::SocketAddr = format!("{}:{}", bind_ip, port).parse()?;
    let domain = if addr.is_ipv6() {
        socket2::Domain::IPV6
    } else {
        socket2::Domain::IPV4
    };
    let sock = socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    let _ = sock.set_reuse_address(true);
    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
    let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
    sock.set_nonblocking(true)?;
    sock.bind(&addr.into())?;
    let std_sock: std::net::UdpSocket = sock.into();
    Ok(tokio::net::UdpSocket::from_std(std_sock)?)
}
