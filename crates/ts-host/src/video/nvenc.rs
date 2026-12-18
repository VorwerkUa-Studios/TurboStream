use crate::video::{EncodedFrame, VideoEncoder};
use anyhow::Result;
use cudarc::driver::CudaContext;
use nvidia_video_codec_sdk::{
    sys::nvEncodeAPI::{
        GUID, NV_ENC_BUFFER_FORMAT, NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID,
        NV_ENC_CODEC_HEVC_GUID, NV_ENC_CONFIG, NV_ENC_INITIALIZE_PARAMS,
        NV_ENC_INITIALIZE_PARAMS_VER, NV_ENC_INPUT_RESOURCE_TYPE, NV_ENC_PIC_TYPE,
        NV_ENC_PRESET_P1_GUID, NV_ENC_PRESET_P2_GUID, NV_ENC_PRESET_P3_GUID,
        NV_ENC_RECONFIGURE_PARAMS, NV_ENC_RECONFIGURE_PARAMS_VER, NV_ENC_TUNING_INFO,
        _NV_ENC_PARAMS_RC_MODE, _NV_ENC_PIC_FLAGS,
    },
    EncodePictureParams, Encoder, EncoderInitParams,
};
use std::sync::Arc;
use ts_protocol::{QualityPreset, VideoCodec};

pub fn probe_nvenc_codecs() -> Vec<VideoCodec> {
    let Ok(cuda_ctx) = CudaContext::new(0) else {
        return Vec::new();
    };
    unsafe {
        let _ = cudarc::driver::sys::cuCtxSetCurrent(cuda_ctx.cu_ctx() as *mut _);
    }
    let Ok(encoder) = Encoder::initialize_with_cuda(cuda_ctx) else {
        return Vec::new();
    };
    let Ok(guids) = encoder.get_encode_guids() else {
        return vec![VideoCodec::H264];
    };
    let mut out = Vec::new();
    if guids.contains(&NV_ENC_CODEC_AV1_GUID) {
        out.push(VideoCodec::Av1);
    }
    if guids.contains(&NV_ENC_CODEC_HEVC_GUID) {
        out.push(VideoCodec::Hevc);
    }
    if guids.contains(&NV_ENC_CODEC_H264_GUID) {
        out.push(VideoCodec::H264);
    }
    out
}

struct CudaDevicePtrGuard(u64);

impl Drop for CudaDevicePtrGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = cudarc::driver::sys::cuMemFree_v2(self.0);
            }
        }
    }
}

pub struct NvencEncoder {
    // Field declaration order defines Rust drop order:
    // 1. Unregister NVENC resource and bitstream while session is alive
    // 2. Destroy NVENC session while CUDA memory and context are alive
    // 3. Free CUDA pitch memory while CUDA context is alive
    // 4. Drop CUDA context last
    input_resource: nvidia_video_codec_sdk::RegisteredResource<'static, ()>,
    output_bitstream: nvidia_video_codec_sdk::Bitstream<'static>,
    session: Box<nvidia_video_codec_sdk::Session>,
    input_device_ptr: CudaDevicePtrGuard,
    _cuda_ctx: Arc<CudaContext>,
    input_pitch: usize,
    width: u32,
    height: u32,
    frame_index: u64,
    codec: VideoCodec,
    encode_guid: GUID,
    preset_guid: GUID,
    tuning: NV_ENC_TUNING_INFO,
    encode_config: NV_ENC_CONFIG,
}

unsafe impl Send for NvencEncoder {}

impl NvencEncoder {
    pub fn new(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_mbps: u32,
        codec: VideoCodec,
        preset: QualityPreset,
    ) -> Result<Self> {
        let actual_codec = match codec {
            VideoCodec::Auto => VideoCodec::H264,
            c => c,
        };
        let encode_guid: GUID = match actual_codec {
            VideoCodec::Av1 => NV_ENC_CODEC_AV1_GUID,
            VideoCodec::Hevc => NV_ENC_CODEC_HEVC_GUID,
            VideoCodec::H264 | VideoCodec::Auto => NV_ENC_CODEC_H264_GUID,
        };
        // NVENC P1 = fastest/lowest latency, P7 = slowest/highest quality.
        let (preset_guid, tuning): (GUID, NV_ENC_TUNING_INFO) = match preset {
            QualityPreset::LegacyLowSpec => (
                NV_ENC_PRESET_P1_GUID,
                NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            ),
            QualityPreset::UltraLowLatency => (
                NV_ENC_PRESET_P2_GUID,
                NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            ),
            _ => (
                NV_ENC_PRESET_P3_GUID,
                NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_LOW_LATENCY,
            ),
        };

        let cuda_ctx = CudaContext::new(0)
            .map_err(|e| anyhow::anyhow!("Failed to init CUDA context: {:?}", e))?;

        unsafe {
            cudarc::driver::sys::cuCtxSetCurrent(cuda_ctx.cu_ctx() as *mut _);
        }

        let encoder = Encoder::initialize_with_cuda(cuda_ctx.clone())
            .map_err(|e| anyhow::anyhow!("Failed to init NVENC: {}", e))?;

        let mut preset_config = encoder
            .get_preset_config(encode_guid, preset_guid, tuning)
            .map_err(|e| anyhow::anyhow!("Failed to get NVENC preset config: {}", e))?;

        let mut encode_config = preset_config.presetCfg;
        let bitrate_bps = bitrate_mbps.max(1) * 1_000_000;
        // Strict CBR with tight VBV keeps bitrate smooth and eliminates Wi-Fi/Tailscale burst drops.
        let vbv_per_frame = (bitrate_bps / fps.max(1)) * 2;
        encode_config.rcParams.rateControlMode = _NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CBR;
        encode_config.rcParams.averageBitRate = bitrate_bps;
        encode_config.rcParams.maxBitRate = bitrate_bps;
        encode_config.rcParams.vbvBufferSize = vbv_per_frame.max(bitrate_bps / 15);
        encode_config.rcParams.vbvInitialDelay = encode_config.rcParams.vbvBufferSize;
        encode_config.gopLength = u32::MAX;
        encode_config.frameIntervalP = 1;

        unsafe {
            match actual_codec {
                VideoCodec::H264 | VideoCodec::Auto => {
                    let h264_config = &mut encode_config.encodeCodecConfig.h264Config;
                    h264_config.set_repeatSPSPPS(1);
                    h264_config.idrPeriod = u32::MAX;
                    h264_config.sliceMode = 0;
                    h264_config.sliceModeData = 0;
                }
                VideoCodec::Hevc => {
                    let hevc_config = &mut encode_config.encodeCodecConfig.hevcConfig;
                    hevc_config.set_repeatSPSPPS(1);
                    hevc_config.idrPeriod = u32::MAX;
                    hevc_config.sliceMode = 0;
                    hevc_config.sliceModeData = 0;
                }
                VideoCodec::Av1 => {
                    let av1_config = &mut encode_config.encodeCodecConfig.av1Config;
                    av1_config.level = 0; // Autoselect
                    av1_config.tier = 0;  // Tier 0
                    av1_config.set_repeatSeqHdr(1);
                    av1_config.idrPeriod = u32::MAX;
                }
            }
        }

        let mut init_params = EncoderInitParams::new(encode_guid, width, height);
        init_params
            .preset_guid(preset_guid)
            .tuning_info(tuning)
            .framerate(fps.max(1), 1)
            .display_aspect_ratio(width, height)
            .enable_picture_type_decision()
            .encode_config(&mut encode_config);

        let buffer_format = NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_ARGB;

        let session = Box::new(
            encoder
                .start_session(buffer_format, init_params)
                .map_err(|e| anyhow::anyhow!("Failed to start NVENC session: {}", e))?,
        );

        let width_bytes = (width * 4) as usize;
        let mut device_ptr: cudarc::driver::sys::CUdeviceptr = 0;
        let mut aligned_pitch: usize = 0;
        let result = unsafe {
            cudarc::driver::sys::cuMemAllocPitch_v2(
                &mut device_ptr,
                &mut aligned_pitch,
                width_bytes,
                height as usize,
                16,
            )
        };
        if result != cudarc::driver::sys::CUresult::CUDA_SUCCESS {
            return Err(anyhow::anyhow!("cuMemAllocPitch failed: {:?}", result));
        }

        let input_resource = unsafe {
            std::mem::transmute::<
                nvidia_video_codec_sdk::RegisteredResource<'_, ()>,
                nvidia_video_codec_sdk::RegisteredResource<'static, ()>,
            >(
                session
                    .register_generic_resource(
                        (),
                        NV_ENC_INPUT_RESOURCE_TYPE::NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR,
                        device_ptr as *mut std::ffi::c_void,
                        aligned_pitch as u32,
                    )
                    .map_err(|e| anyhow::anyhow!("Failed to register CUDA resource: {}", e))?,
            )
        };

        let output_bitstream = unsafe {
            std::mem::transmute::<
                nvidia_video_codec_sdk::Bitstream<'_>,
                nvidia_video_codec_sdk::Bitstream<'static>,
            >(
                session
                    .create_output_bitstream()
                    .map_err(|e| anyhow::anyhow!("Failed to create output bitstream: {}", e))?,
            )
        };

        tracing::info!(
            "NVENC encoder ready: {}x{} @ {}fps, {}Mbps, codec={:?}",
            width,
            height,
            fps,
            bitrate_mbps,
            actual_codec
        );

        Ok(Self {
            input_resource,
            output_bitstream,
            session,
            input_device_ptr: CudaDevicePtrGuard(device_ptr),
            _cuda_ctx: cuda_ctx,
            input_pitch: aligned_pitch,
            width,
            height,
            frame_index: 0,
            codec: actual_codec,
            encode_guid,
            preset_guid,
            tuning,
            encode_config,
        })
    }
}

impl VideoEncoder for NvencEncoder {
    fn encode_frame_bgra(&mut self, bgra_data: &[u8], force_idr: bool) -> Result<EncodedFrame> {
        let width_bytes = (self.width * 4) as usize;
        let expected_size = width_bytes * (self.height as usize);
        if bgra_data.len() < expected_size {
            return Err(anyhow::anyhow!(
                "BGRA data too small: {} < {}",
                bgra_data.len(),
                expected_size
            ));
        }

        unsafe {
            cudarc::driver::sys::cuCtxSetCurrent(self._cuda_ctx.cu_ctx() as *mut _);
        }

        use cudarc::driver::sys;
        let memcpy_frame = sys::CUDA_MEMCPY2D {
            srcXInBytes: 0,
            srcY: 0,
            srcMemoryType: sys::CUmemorytype_enum::CU_MEMORYTYPE_HOST,
            srcHost: bgra_data.as_ptr() as *const _,
            srcDevice: 0,
            srcArray: std::ptr::null_mut(),
            srcPitch: width_bytes,

            dstXInBytes: 0,
            dstY: 0,
            dstMemoryType: sys::CUmemorytype_enum::CU_MEMORYTYPE_DEVICE,
            dstHost: std::ptr::null_mut(),
            dstDevice: self.input_device_ptr.0,
            dstArray: std::ptr::null_mut(),
            dstPitch: self.input_pitch,

            WidthInBytes: width_bytes,
            Height: self.height as usize,
        };
        let res = unsafe { sys::cuMemcpy2D_v2(&memcpy_frame) };
        if res != sys::CUresult::CUDA_SUCCESS {
            return Err(anyhow::anyhow!("cuMemcpy2D_v2 failed: {:?}", res));
        }

        let is_first = self.frame_index == 0;
        let emit_idr = force_idr || is_first;
        let flags = if emit_idr {
            (_NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR as u32)
                | (_NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_OUTPUT_SPSPPS as u32)
        } else {
            0
        };

        let params = EncodePictureParams {
            input_timestamp: self.frame_index,
            picture_type: if emit_idr {
                NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR
            } else {
                NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_UNKNOWN
            },
            encode_pic_flags: flags,
            codec_params: None,
        };

        self.session
            .encode_picture(&mut self.input_resource, &mut self.output_bitstream, params)
            .map_err(|e| anyhow::anyhow!("Encode failed: {}", e))?;

        let lock = self
            .output_bitstream
            .lock()
            .map_err(|e| anyhow::anyhow!("Failed to lock output bitstream: {}", e))?;
        let pic_type = lock.picture_type();
        let is_keyframe = emit_idr
            || matches!(
                pic_type,
                NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR | NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_I
            );
        let data = lock.data().to_vec();

        self.frame_index += 1;

        Ok(EncodedFrame { data, is_keyframe })
    }

    fn try_reconfigure(&mut self, fps: u32, bitrate_mbps: u32) -> bool {
        let safe_fps = fps.max(1);
        let bitrate_bps = bitrate_mbps.max(1) * 1_000_000;
        let vbv_per_frame = (bitrate_bps / safe_fps) * 2;

        let prev_cfg = self.encode_config;
        self.encode_config.rcParams.rateControlMode = _NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CBR;
        self.encode_config.rcParams.averageBitRate = bitrate_bps;
        self.encode_config.rcParams.maxBitRate = bitrate_bps;
        self.encode_config.rcParams.vbvBufferSize = vbv_per_frame.max(bitrate_bps / 15);
        self.encode_config.rcParams.vbvInitialDelay = self.encode_config.rcParams.vbvBufferSize;

        unsafe {
            cudarc::driver::sys::cuCtxSetCurrent(self._cuda_ctx.cu_ctx() as *mut _);
        }

        let mut reconfig = NV_ENC_RECONFIGURE_PARAMS {
            version: NV_ENC_RECONFIGURE_PARAMS_VER,
            reInitEncodeParams: NV_ENC_INITIALIZE_PARAMS {
                version: NV_ENC_INITIALIZE_PARAMS_VER,
                encodeGUID: self.encode_guid,
                presetGUID: self.preset_guid,
                encodeWidth: self.width,
                encodeHeight: self.height,
                darWidth: self.width,
                darHeight: self.height,
                frameRateNum: safe_fps,
                frameRateDen: 1,
                enablePTD: 1,
                tuningInfo: self.tuning,
                encodeConfig: &mut self.encode_config,
                ..Default::default()
            },
            ..Default::default()
        };

        match self.session.reconfigure(&mut reconfig) {
            Ok(()) => {
                tracing::info!(
                    "NVENC live-reconfigured: {}x{} @ {}fps, {}Mbps (zero-stutter)",
                    self.width,
                    self.height,
                    safe_fps,
                    bitrate_mbps
                );
                true
            }
            Err(e) => {
                self.encode_config = prev_cfg;
                tracing::warn!("NVENC live reconfigure failed ({}), will recreate encoder.", e);
                false
            }
        }
    }

    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn backend_name(&self) -> &'static str {
        "NVENC (CUDA)"
    }
}

