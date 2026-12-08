use anyhow::Result;
use opus::{Decoder, Encoder, Application, Channels};

pub const SAMPLE_RATE: u32 = 48000;
pub const AUDIO_FRAME_SIZE: usize = 960; // 20ms at 48kHz

pub struct AudioEncoder {
    encoder: Encoder,
}

impl AudioEncoder {
    pub fn new(channels: u16, bitrate: i32) -> Result<Self> {
        let ch = match channels {
            1 => Channels::Mono,
            2 => Channels::Stereo,
            _ => return Err(anyhow::anyhow!("Unsupported channel count")),
        };
        
        // LowDelay application is optimized for streaming voice/game audio
        let mut encoder = Encoder::new(SAMPLE_RATE, ch, Application::LowDelay)?;
        encoder.set_bitrate(opus::Bitrate::Bits(bitrate))?;
        encoder.set_inband_fec(true)?; // Enable forward error correction inside Opus packets

        Ok(Self { encoder })
    }

    /// Encodes interleaved PCM 16-bit samples to Opus packet
    pub fn encode(&mut self, input: &[i16]) -> Result<Vec<u8>> {
        let mut output = vec![0u8; 1500]; // Max UDP payload size
        let len = self.encoder.encode(input, &mut output)?;
        output.truncate(len);
        Ok(output)
    }
}

pub struct AudioDecoder {
    decoder: Decoder,
    channels: u16,
}

impl AudioDecoder {
    pub fn new(channels: u16) -> Result<Self> {
        let ch = match channels {
            1 => Channels::Mono,
            2 => Channels::Stereo,
            _ => return Err(anyhow::anyhow!("Unsupported channel count")),
        };
        
        let decoder = Decoder::new(SAMPLE_RATE, ch)?;
        Ok(Self { decoder, channels })
    }

    /// Decodes an Opus packet to interleaved PCM 16-bit samples.
    /// If `packet` is None, triggers Packet Loss Concealment (PLC).
    pub fn decode(&mut self, packet: Option<&[u8]>, fec: bool) -> Result<Vec<i16>> {
        // Output buffer size: channels * frame_size
        let mut output = vec![0i16; 2 * AUDIO_FRAME_SIZE]; 
        
        let len = if let Some(data) = packet {
            self.decoder.decode(data, &mut output, fec)?
        } else {
            // Trigger PLC
            let empty: &[u8] = &[];
            self.decoder.decode(empty, &mut output, false)?
        };

        // Truncate based on actual returned samples
        // Note: `decode` returns the number of samples PER CHANNEL
        output.truncate(len * self.channels as usize);
        
        Ok(output)
    }
}
