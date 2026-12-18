pub mod capture;
pub mod mft_encoder;
pub mod nvenc;
pub mod virtual_display;

use anyhow::Result;
use ts_protocol::{QualityPreset, VideoCodec};

pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub is_keyframe: bool,
}

pub trait VideoEncoder: Send {
    fn encode_frame_bgra(&mut self, bgra_data: &[u8], force_idr: bool) -> Result<EncodedFrame>;
    /// Live-update bitrate and/or FPS without destroying the encoder session.
    /// Returns `true` if reconfigured in place, `false` if caller should recreate the encoder.
    fn try_reconfigure(&mut self, _fps: u32, _bitrate_mbps: u32) -> bool {
        false
    }
    fn codec(&self) -> VideoCodec;
    fn backend_name(&self) -> &'static str;
}

#[derive(Debug, Clone)]
pub struct HostVideoCapabilities {
    pub nvenc_codecs: Vec<VideoCodec>,
    pub mft_codecs: Vec<VideoCodec>,
}

impl HostVideoCapabilities {
    pub fn probe() -> Self {
        let nvenc_codecs = nvenc::probe_nvenc_codecs();
        let mft_codecs = if nvenc_codecs.is_empty() {
            mft_encoder::probe_mft_codecs()
        } else {
            Vec::new()
        };
        Self {
            nvenc_codecs,
            mft_codecs,
        }
    }

    pub fn supported_codecs(&self) -> Vec<VideoCodec> {
        if !self.nvenc_codecs.is_empty() {
            self.nvenc_codecs.clone()
        } else if !self.mft_codecs.is_empty() {
            self.mft_codecs.clone()
        } else {
            vec![VideoCodec::H264]
        }
    }
}

pub fn create_video_encoder(
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    codec: VideoCodec,
    preset: QualityPreset,
) -> Result<Box<dyn VideoEncoder>> {
    let target = match codec {
        VideoCodec::Auto => VideoCodec::H264,
        c => c,
    };

    match nvenc::NvencEncoder::new(width, height, fps, bitrate_mbps, target, preset) {
        Ok(enc) => Ok(Box::new(enc)),
        Err(nv_err) => {
            tracing::warn!("NVENC unavailable for {:?} ({}). Trying Windows MFT fallback...", target, nv_err);
            let mft = mft_encoder::MftEncoder::new(width, height, fps, bitrate_mbps, target)?;
            Ok(Box::new(mft))
        }
    }
}
