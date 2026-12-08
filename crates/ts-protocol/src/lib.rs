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
    client_config_dir, client_config_path, host_config_dir, host_config_path, load_client_config,
    load_host_config, save_client_config, save_host_config, ClientConfig, HardwareTier, HostConfig,
    PairedClientRecord, QualityPreset, SavedHostProfile, VideoCodec,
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
