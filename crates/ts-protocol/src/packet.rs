use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ChannelId {
    Control = 0,
    Video = 1,
    Audio = 2,
    Mic = 3,
}

impl TryFrom<u8> for ChannelId {
    type Error = anyhow::Error;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            0 => Ok(ChannelId::Control),
            1 => Ok(ChannelId::Video),
            2 => Ok(ChannelId::Audio),
            3 => Ok(ChannelId::Mic),
            _ => Err(anyhow::anyhow!("Invalid channel ID")),
        }
    }
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PacketFlags: u8 {
        const NONE = 0x0;
        const KEYFRAME = 0x1;
        const FEC_PARITY = 0x2;
        const NACK = 0x4;
        const FRAGMENT = 0x8;
        const IDR_REQUEST = 0x10;
    }
}

#[derive(Debug, Clone)]
pub struct PacketHeader {
    pub channel: ChannelId,
    pub flags: PacketFlags,
    pub sequence: u16,
    pub timestamp_us: u32,
}

impl PacketHeader {
    pub const SIZE: usize = 8;

    pub fn encode(&self, buf: &mut [u8]) -> anyhow::Result<()> {
        if buf.len() < Self::SIZE {
            return Err(anyhow::anyhow!("Buffer too small"));
        }
        // byte 0: channel (high 4 bits) + flags low nibble (low 4 bits)
        buf[0] = ((self.channel as u8) << 4) | (self.flags.bits() & 0x0F);
        // byte 1: flags high nibble (supports IDR_REQUEST=0x10 etc.)
        buf[1] = self.flags.bits() >> 4;
        // bytes 2-3: sequence (big endian)
        buf[2..4].copy_from_slice(&self.sequence.to_be_bytes());
        // bytes 4-7: timestamp
        buf[4..8].copy_from_slice(&self.timestamp_us.to_be_bytes());
        Ok(())
    }

    pub fn decode(buf: &[u8]) -> anyhow::Result<Self> {
        if buf.len() < Self::SIZE {
            return Err(anyhow::anyhow!("Buffer too small"));
        }
        let channel = ChannelId::try_from(buf[0] >> 4)?;
        let flags = PacketFlags::from_bits_truncate((buf[0] & 0x0F) | (buf[1] << 4));
        let sequence = u16::from_be_bytes([buf[2], buf[3]]);
        let timestamp_us = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);

        Ok(Self {
            channel,
            flags,
            sequence,
            timestamp_us,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handshake {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_bitrate: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InputEvent {
    MouseMove { dx: i32, dy: i32 },
    MouseAbsolute { x: f32, y: f32 },
    MouseButton { button: u8, pressed: bool },
    MouseWheel { dx: i32, dy: i32 },
    Key { vk: u16, scancode: u16, pressed: bool, extended: bool },
    ClipboardSync(String),
    StreamControl(HostControlCommand),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HostControlCommand {
    SetBitrateMbps(u32),
    SetFps(u32),
    SwitchDisplay(u32),
    SwitchAudioDevice(String),
    SwitchMicDevice(String),
    ForceKeyframe,
}
