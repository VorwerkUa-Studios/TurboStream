use anyhow::Result;
use ts_protocol::{HardwareTier, QualityPreset, VideoCodec};

#[derive(Debug, Clone)]
pub struct ClientHardwareCapabilities {
    /// All codecs this client can decode (hardware or software fallback).
    pub supported_codecs: Vec<VideoCodec>,
    /// Subset of codecs that have true hardware-accelerated decoding.
    pub hw_codecs: Vec<VideoCodec>,
    pub recommended_preset: QualityPreset,
    pub hardware_tier: HardwareTier,
    pub decoder_backend: String,
}

#[derive(Debug, Clone)]
pub enum DecodedFrame {
    Nv12 {
        y_data: Vec<u8>,
        y_pitch: usize,
        uv_data: Vec<u8>,
        uv_pitch: usize,
        width: u32,
        height: u32,
    },
    I420 {
        y_data: Vec<u8>,
        y_pitch: usize,
        u_data: Vec<u8>,
        u_pitch: usize,
        v_data: Vec<u8>,
        v_pitch: usize,
        width: u32,
        height: u32,
    },
}

// ============================================================================
// WINDOWS NATIVE MEDIA FOUNDATION DECODER (Zero External Dependencies)
// ============================================================================
#[cfg(windows)]
mod win_mft {
    use super::*;
    use anyhow::anyhow;
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFMediaBuffer, IMFSample, IMFTransform, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFTEnumEx, MFVideoFormat_AV1,
        MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_REGISTER_TYPE_INFO,
        MF_API_VERSION, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
        MF_MT_SUBTYPE, MFMediaType_Video, MFSTARTUP_LITE,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

    fn pack_u64(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | (lo as u64)
    }

    fn unpack_u64(val: u64) -> (u32, u32) {
        ((val >> 32) as u32, (val & 0xFFFF_FFFF) as u32)
    }

    unsafe fn has_decoder_mft(subtype: windows::core::GUID, hw_only: bool) -> bool {
        let in_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let mut activate: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        let flags = if hw_only {
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER
        } else {
            MFT_ENUM_FLAG_HARDWARE
                | MFT_ENUM_FLAG_SYNCMFT
                | MFT_ENUM_FLAG_ASYNCMFT
                | MFT_ENUM_FLAG_SORTANDFILTER
        };

        let ok = unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                Some(&in_info),
                None,
                &mut activate,
                &mut count,
            )
            .is_ok()
        };
        if ok && !activate.is_null() {
            let slice = unsafe { std::slice::from_raw_parts_mut(activate, count as usize) };
            for item in slice {
                *item = None;
            }
            unsafe { CoTaskMemFree(Some(activate as *const _)) };
            return count > 0;
        }
        false
    }

    pub fn probe() -> ClientHardwareCapabilities {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_API_VERSION, MFSTARTUP_LITE);

            let hw_av1 = has_decoder_mft(MFVideoFormat_AV1, true);
            let hw_hevc = has_decoder_mft(MFVideoFormat_HEVC, true);
            let hw_h264 = has_decoder_mft(MFVideoFormat_H264, true);

            let mut hw_codecs = Vec::new();
            if hw_av1 {
                hw_codecs.push(VideoCodec::Av1);
            }
            if hw_hevc {
                hw_codecs.push(VideoCodec::Hevc);
            }
            if hw_h264 {
                hw_codecs.push(VideoCodec::H264);
            }

            let mut supported = Vec::new();
            if hw_av1 || has_decoder_mft(MFVideoFormat_AV1, false) {
                supported.push(VideoCodec::Av1);
            }
            if hw_hevc || has_decoder_mft(MFVideoFormat_HEVC, false) {
                supported.push(VideoCodec::Hevc);
            }
            supported.push(VideoCodec::H264);

            let (tier, preset, backend) = if hw_av1 {
                (
                    HardwareTier::Ultra,
                    QualityPreset::UltraLowLatency,
                    "Windows Media Foundation (HW AV1/HEVC/H.264)".to_string(),
                )
            } else if hw_hevc {
                (
                    HardwareTier::Balanced,
                    QualityPreset::Balanced,
                    "Windows Media Foundation (HW HEVC/H.264)".to_string(),
                )
            } else if hw_h264 {
                (
                    HardwareTier::Balanced,
                    QualityPreset::LegacyLowSpec,
                    "Windows Media Foundation (HW H.264)".to_string(),
                )
            } else {
                (
                    HardwareTier::Legacy,
                    QualityPreset::LegacyLowSpec,
                    "Windows Media Foundation (Software)".to_string(),
                )
            };

            ClientHardwareCapabilities {
                supported_codecs: supported,
                hw_codecs,
                recommended_preset: preset,
                hardware_tier: tier,
                decoder_backend: backend,
            }
        }
    }

    pub struct VideoDecoder {
        transform: IMFTransform,
        width: u32,
        height: u32,
        stride: usize,
        frame_index: u64,
        backend: String,
    }

    unsafe impl Send for VideoDecoder {}

    impl VideoDecoder {
        pub fn new(codec: VideoCodec, width: u32, height: u32, force_software: bool) -> Result<Self> {
            let subtype = match codec {
                VideoCodec::Av1 => MFVideoFormat_AV1,
                VideoCodec::Hevc => MFVideoFormat_HEVC,
                _ => MFVideoFormat_H264,
            };

            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_API_VERSION, MFSTARTUP_LITE)?;

                let in_info = MFT_REGISTER_TYPE_INFO {
                    guidMajorType: MFMediaType_Video,
                    guidSubtype: subtype,
                };
                let mut activate: *mut Option<IMFActivate> = std::ptr::null_mut();
                let mut count = 0u32;
                let mut used_hw = false;

                if !force_software {
                    let hw_flags = MFT_ENUM_FLAG_HARDWARE
                        | MFT_ENUM_FLAG_SYNCMFT
                        | MFT_ENUM_FLAG_SORTANDFILTER;
                    let _ = MFTEnumEx(
                        MFT_CATEGORY_VIDEO_DECODER,
                        hw_flags,
                        Some(&in_info),
                        None,
                        &mut activate,
                        &mut count,
                    );
                    if count > 0 && !activate.is_null() {
                        used_hw = true;
                    } else if !activate.is_null() {
                        CoTaskMemFree(Some(activate as *const _));
                        activate = std::ptr::null_mut();
                    }
                }

                if count == 0 || activate.is_null() {
                    let sw_flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
                    MFTEnumEx(
                        MFT_CATEGORY_VIDEO_DECODER,
                        sw_flags,
                        Some(&in_info),
                        None,
                        &mut activate,
                        &mut count,
                    )?;
                }

                if count == 0 || activate.is_null() {
                    return Err(anyhow!("No synchronous Windows decoder MFT found for {:?}", codec));
                }

                let mut selected: Option<IMFTransform> = None;
                let slice = std::slice::from_raw_parts_mut(activate, count as usize);
                for item in slice.iter_mut() {
                    if selected.is_none() {
                        if let Some(act) = item {
                            if let Ok(t) = act.ActivateObject::<IMFTransform>() {
                                selected = Some(t);
                            }
                        }
                    }
                    *item = None;
                }
                CoTaskMemFree(Some(activate as *const _));

                let transform = selected.ok_or_else(|| anyhow!("Failed to activate decoder MFT"))?;

                let in_type = MFCreateMediaType()?;
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                in_type.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
                in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
                in_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?;
                transform.SetInputType(0, &in_type, 0)?;

                Self::select_nv12_output(&transform)?;

                let _ = transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

                let backend = if used_hw {
                    "Windows MFT (Hardware)".to_string()
                } else {
                    "Windows MFT (Software)".to_string()
                };

                Ok(Self {
                    transform,
                    width,
                    height,
                    stride: width as usize,
                    frame_index: 0,
                    backend,
                })
            }
        }

        pub fn backend_name(&self) -> &str {
            &self.backend
        }

        unsafe fn select_nv12_output(transform: &IMFTransform) -> Result<()> {
            for idx in 0..32 {
                let Ok(avail) = (unsafe { transform.GetOutputAvailableType(0, idx) }) else {
                    break;
                };
                if let Ok(sub) = unsafe { avail.GetGUID(&MF_MT_SUBTYPE) } {
                    if sub == MFVideoFormat_NV12 {
                        unsafe { transform.SetOutputType(0, &avail, 0)? };
                        return Ok(());
                    }
                }
            }
            let out_type = unsafe { MFCreateMediaType()? };
            unsafe {
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                transform.SetOutputType(0, &out_type, 0)?;
            }
            Ok(())
        }

        fn refresh_output_metrics(&mut self) {
            unsafe {
                if let Ok(cur) = self.transform.GetOutputCurrentType(0) {
                    if let Ok(sz) = cur.GetUINT64(&MF_MT_FRAME_SIZE) {
                        let (w, h) = unpack_u64(sz);
                        if w > 0 && h > 0 {
                            self.width = w;
                            self.height = h;
                        }
                    }
                    if let Ok(st) = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                        let s = (st as i32).unsigned_abs() as usize;
                        if s >= self.width as usize {
                            self.stride = s;
                        }
                    } else {
                        self.stride = self.width as usize;
                    }
                }
            }
        }

        pub fn decode_recycled(
            &mut self,
            nal_data: &[u8],
            recycle_buf: Option<(Vec<u8>, Vec<u8>)>,
        ) -> Result<Option<DecodedFrame>> {
            if nal_data.is_empty() {
                return Ok(None);
            }

            unsafe {
                let sample: IMFSample = MFCreateSample()?;
                let buf: IMFMediaBuffer = MFCreateMemoryBuffer(nal_data.len() as u32)?;
                let mut ptr = std::ptr::null_mut();
                buf.Lock(&mut ptr, None, None)?;
                std::ptr::copy_nonoverlapping(nal_data.as_ptr(), ptr, nal_data.len());
                buf.Unlock()?;
                buf.SetCurrentLength(nal_data.len() as u32)?;
                sample.AddBuffer(&buf)?;
                sample.SetSampleTime((self.frame_index as i64) * 166_667)?;
                self.frame_index += 1;

                let _ = self.transform.ProcessInput(0, &sample, 0);

                let mut latest_frame: Option<DecodedFrame> = None;

                for _ in 0..8 {
                    let out_info = self.transform.GetOutputStreamInfo(0)?;
                    let alloc_size = out_info.cbSize.max((self.width * self.height * 2).max(1024 * 1024));
                    let out_sample = MFCreateSample()?;
                    let out_buf = MFCreateMemoryBuffer(alloc_size)?;
                    out_sample.AddBuffer(&out_buf)?;

                    let mut output_buffers = [MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: std::mem::ManuallyDrop::new(Some(out_sample)),
                        dwStatus: 0,
                        pEvents: std::mem::ManuallyDrop::new(None),
                    }];
                    let mut status = 0u32;
                    let res = self.transform.ProcessOutput(0, &mut output_buffers, &mut status);
                    let extracted = std::mem::ManuallyDrop::take(&mut output_buffers[0].pSample);
                    let _ = std::mem::ManuallyDrop::take(&mut output_buffers[0].pEvents);

                    match res {
                        Ok(()) => {
                            self.refresh_output_metrics();
                            if let Some(s) = extracted {
                                let mbuf = s.ConvertToContiguousBuffer()?;
                                let mut p = std::ptr::null_mut();
                                let mut cur_len = 0u32;
                                mbuf.Lock(&mut p, None, Some(&mut cur_len))?;
                                let raw = std::slice::from_raw_parts(p, cur_len as usize);

                                let w = self.width as usize;
                                let h = self.height as usize;
                                let stride = self.stride.max(w);
                                let y_size = stride * h;
                                let uv_size = stride * (h / 2);

                                if raw.len() >= y_size + uv_size {
                                    // Actually reuse recycled Vec allocations instead of reallocating every frame.
                                    let (mut y_data, mut uv_data) = match recycle_buf.take() {
                                        Some((mut y, mut uv)) => {
                                            y.clear();
                                            uv.clear();
                                            if y.capacity() < y_size {
                                                y.reserve(y_size);
                                            }
                                            if uv.capacity() < uv_size {
                                                uv.reserve(uv_size);
                                            }
                                            (y, uv)
                                        }
                                        None => (Vec::with_capacity(y_size), Vec::with_capacity(uv_size)),
                                    };
                                    y_data.extend_from_slice(&raw[..y_size]);
                                    uv_data.extend_from_slice(&raw[y_size..y_size + uv_size]);
                                    latest_frame = Some(DecodedFrame::Nv12 {
                                        y_data,
                                        y_pitch: stride,
                                        uv_data,
                                        uv_pitch: stride,
                                        width: self.width,
                                        height: self.height,
                                    });
                                }
                                mbuf.Unlock()?;
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                            let _ = Self::select_nv12_output(&self.transform);
                            self.refresh_output_metrics();
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                        Err(_) => break,
                    }
                }

                Ok(latest_frame)
            }
        }
    }
}

#[cfg(windows)]
pub use win_mft::{probe as probe_client_capabilities, VideoDecoder};

// ============================================================================
// LINUX FFMPEG MULTI-BACKEND DECODER (CUDA/NVDEC -> VAAPI -> VULKAN -> CPU)
// ============================================================================
#[cfg(target_os = "linux")]
mod linux_ffmpeg {
    use super::*;
    use ffmpeg_next as ffmpeg;

    unsafe extern "C" fn get_hw_format(
        ctx: *mut ffmpeg::sys::AVCodecContext,
        pix_fmts: *const ffmpeg::sys::AVPixelFormat,
    ) -> ffmpeg::sys::AVPixelFormat {
        let mut p = pix_fmts;
        unsafe {
            let wanted = if !ctx.is_null() && !(*ctx).opaque.is_null() {
                *((*ctx).opaque as *const ffmpeg::sys::AVPixelFormat)
            } else {
                ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_NONE
            };
            while *p != ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_NONE {
                if *p == wanted {
                    return *p;
                }
                p = p.add(1);
            }
            tracing::warn!("HW pixel format {:?} not offered, falling back to software", wanted);
            ffmpeg::sys::avcodec_default_get_format(ctx, pix_fmts)
        }
    }

    fn codec_to_ffmpeg(codec: VideoCodec) -> ffmpeg::codec::Id {
        match codec {
            VideoCodec::Av1 => ffmpeg::codec::Id::AV1,
            VideoCodec::Hevc => ffmpeg::codec::Id::HEVC,
            VideoCodec::H264 | VideoCodec::Auto => ffmpeg::codec::Id::H264,
        }
    }

    fn try_create_hw_device(
        hw_type: ffmpeg::sys::AVHWDeviceType,
        candidates: &[Option<&str>],
    ) -> Option<(*mut ffmpeg::sys::AVBufferRef, String)> {
        unsafe {
            for candidate in candidates {
                let mut ctx = std::ptr::null_mut();
                let c_path = candidate.and_then(|p| std::ffi::CString::new(p).ok());
                let dev_ptr = c_path
                    .as_ref()
                    .map(|c| c.as_ptr())
                    .unwrap_or(std::ptr::null());
                let ret = ffmpeg::sys::av_hwdevice_ctx_create(
                    &mut ctx,
                    hw_type,
                    dev_ptr,
                    std::ptr::null_mut(),
                    0,
                );
                if ret >= 0 && !ctx.is_null() {
                    let label = candidate.unwrap_or("default").to_string();
                    return Some((ctx, label));
                }
            }
        }
        None
    }

    fn codec_supports_hw_type(codec_id: ffmpeg::codec::Id, hw_type: ffmpeg::sys::AVHWDeviceType) -> bool {
        let Some(codec) = ffmpeg::decoder::find(codec_id) else {
            return false;
        };
        unsafe {
            for i in 0..32 {
                let cfg = ffmpeg::sys::avcodec_get_hw_config(codec.as_ptr(), i);
                if cfg.is_null() {
                    break;
                }
                if (*cfg).device_type == hw_type
                    && ((*cfg).methods & ffmpeg::sys::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32) != 0
                {
                    return true;
                }
            }
        }
        false
    }

    fn probe_vaapi_codecs_with_vainfo(dev: &str) -> Option<Vec<VideoCodec>> {
        let mut cmd = std::process::Command::new("vainfo");
        if dev != "default" && dev.starts_with("/dev/") {
            cmd.args(["--display", "drm", "--device", dev]);
        }
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let has_vld = |profile: &str| {
            text.lines()
                .any(|l| l.contains(profile) && l.contains("VAEntrypointVLD"))
        };
        let mut codecs = Vec::new();
        if has_vld("VAProfileAV1") {
            codecs.push(VideoCodec::Av1);
        }
        if has_vld("VAProfileHEVCMain") {
            codecs.push(VideoCodec::Hevc);
        }
        if has_vld("VAProfileH264") || codecs.is_empty() {
            codecs.push(VideoCodec::H264);
        }
        Some(codecs)
    }

    fn probe_cuda_av1_support() -> bool {
        // Ampere (RTX 30xx), Ada (RTX 40xx), Blackwell (RTX 50xx) and newer support AV1 NVDEC.
        if let Ok(out) = std::process::Command::new("nvidia-smi")
            .args(["--query-gpu=name", "--format=csv,noheader"])
            .output()
        {
            if out.status.success() {
                let name = String::from_utf8_lossy(&out.stdout).to_uppercase();
                return name.contains("RTX 30")
                    || name.contains("RTX 40")
                    || name.contains("RTX 50")
                    || name.contains("RTX 60")
                    || name.contains("ADA")
                    || name.contains("BLACKWELL")
                    || name.contains("AMPERE")
                    || name.contains("L4")
                    || name.contains("L40");
            }
        }
        false
    }

    pub fn probe() -> ClientHardwareCapabilities {
        let _ = ffmpeg::init();

        // 1. Check NVIDIA CUDA / NVDEC
        if let Some((ctx, dev)) = try_create_hw_device(
            ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
            &[None],
        ) {
            unsafe {
                let mut c = ctx;
                ffmpeg::sys::av_buffer_unref(&mut c);
            }
            let mut hw_codecs = Vec::new();
            let has_av1 = probe_cuda_av1_support()
                && codec_supports_hw_type(ffmpeg::codec::Id::AV1, ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA);
            if has_av1 {
                hw_codecs.push(VideoCodec::Av1);
            }
            if codec_supports_hw_type(ffmpeg::codec::Id::HEVC, ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA) {
                hw_codecs.push(VideoCodec::Hevc);
            }
            hw_codecs.push(VideoCodec::H264);

            return ClientHardwareCapabilities {
                supported_codecs: hw_codecs.clone(),
                hw_codecs,
                recommended_preset: if has_av1 {
                    QualityPreset::UltraLowLatency
                } else {
                    QualityPreset::Balanced
                },
                hardware_tier: if has_av1 {
                    HardwareTier::Ultra
                } else {
                    HardwareTier::Balanced
                },
                decoder_backend: format!("NVDEC / CUDA ({})", dev),
            };
        }

        // 2. Check VA-API (prefer primary renderD128, then secondary renderD129, then default)
        if let Some((ctx, dev)) = try_create_hw_device(
            ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            &[
                Some("/dev/dri/renderD128"),
                Some("/dev/dri/renderD129"),
                None,
            ],
        ) {
            unsafe {
                let mut c = ctx;
                ffmpeg::sys::av_buffer_unref(&mut c);
            }
            let hw_codecs = probe_vaapi_codecs_with_vainfo(&dev).unwrap_or_else(|| vec![VideoCodec::H264]);

            let has_av1 = hw_codecs.contains(&VideoCodec::Av1);
            let has_hevc = hw_codecs.contains(&VideoCodec::Hevc);
            return ClientHardwareCapabilities {
                supported_codecs: hw_codecs.clone(),
                hw_codecs,
                recommended_preset: if has_av1 {
                    QualityPreset::UltraLowLatency
                } else if has_hevc {
                    QualityPreset::Balanced
                } else {
                    QualityPreset::LegacyLowSpec
                },
                hardware_tier: if has_av1 {
                    HardwareTier::Ultra
                } else if has_hevc {
                    HardwareTier::Balanced
                } else {
                    HardwareTier::Legacy
                },
                decoder_backend: format!("VA-API ({})", dev),
            };
        }

        // 3. Check Vulkan Video and probe supported HW codecs via FFmpeg hw_config
        if let Some((ctx, dev)) = try_create_hw_device(
            ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN,
            &[None],
        ) {
            unsafe {
                let mut c = ctx;
                ffmpeg::sys::av_buffer_unref(&mut c);
            }
            let mut hw_codecs = Vec::new();
            for (codec, id) in [
                (VideoCodec::Av1, ffmpeg::codec::Id::AV1),
                (VideoCodec::Hevc, ffmpeg::codec::Id::HEVC),
                (VideoCodec::H264, ffmpeg::codec::Id::H264),
            ] {
                if codec_supports_hw_type(id, ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN) {
                    hw_codecs.push(codec);
                }
            }
            if hw_codecs.is_empty() {
                hw_codecs.push(VideoCodec::H264);
            }
            let has_hevc = hw_codecs.contains(&VideoCodec::Hevc);
            return ClientHardwareCapabilities {
                supported_codecs: hw_codecs.clone(),
                hw_codecs,
                recommended_preset: if has_hevc {
                    QualityPreset::Balanced
                } else {
                    QualityPreset::LegacyLowSpec
                },
                hardware_tier: if has_hevc {
                    HardwareTier::Balanced
                } else {
                    HardwareTier::Legacy
                },
                decoder_backend: format!("Vulkan Video ({})", dev),
            };
        }

        // 4. Software CPU fallback
        ClientHardwareCapabilities {
            supported_codecs: vec![VideoCodec::H264],
            hw_codecs: Vec::new(),
            recommended_preset: QualityPreset::LegacyLowSpec,
            hardware_tier: HardwareTier::Legacy,
            decoder_backend: "Software CPU (FFmpeg)".to_string(),
        }
    }

    pub struct VideoDecoder {
        ctx_ptr: *mut ffmpeg::sys::AVCodecContext,
        hw_device_ctx: *mut ffmpeg::sys::AVBufferRef,
        hw_pix_fmt: ffmpeg::sys::AVPixelFormat,
        _opaque_fmt: Option<Box<ffmpeg::sys::AVPixelFormat>>,
        frame: ffmpeg::frame::Video,
        sw_frame: *mut ffmpeg::sys::AVFrame,
        backend: String,
    }

    unsafe impl Send for VideoDecoder {}

    impl VideoDecoder {
        pub fn new(codec: VideoCodec, width: u32, height: u32, force_software: bool) -> Result<Self> {
            ffmpeg::init().map_err(|e| anyhow::anyhow!("FFmpeg init failed: {}", e))?;

            let codec_id = codec_to_ffmpeg(codec);
            let decoder = ffmpeg::decoder::find(codec_id)
                .ok_or_else(|| anyhow::anyhow!("Decoder for {:?} not found", codec))?;

            unsafe {
                let raw = ffmpeg::sys::avcodec_alloc_context3(decoder.as_ptr());
                if raw.is_null() {
                    return Err(anyhow::anyhow!("Failed to allocate codec context"));
                }
                (*raw).width = width as i32;
                (*raw).height = height as i32;
                (*raw).flags |= ffmpeg::sys::AV_CODEC_FLAG_LOW_DELAY as i32;
                (*raw).flags2 |= ffmpeg::sys::AV_CODEC_FLAG2_FAST as i32;

                let mut hw_device_ctx = std::ptr::null_mut();
                let mut hw_pix_fmt = ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_NONE;
                let mut opaque_fmt: Option<Box<ffmpeg::sys::AVPixelFormat>> = None;
                let mut backend_label = String::from("Software CPU (FFmpeg)");

                if !force_software {
                    let backends: &[(_, &[Option<&str>], _)] = &[
                        (
                            ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
                            &[None],
                            ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_CUDA,
                        ),
                        (
                            ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                            &[Some("/dev/dri/renderD129"), Some("/dev/dri/renderD128"), None],
                            ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_VAAPI,
                        ),
                        (
                            ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN,
                            &[None],
                            ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_VULKAN,
                        ),
                    ];

                    for &(hw_type, candidates, pix_fmt) in backends {
                        if !codec_supports_hw_type(codec_id, hw_type) {
                            continue;
                        }
                        if let Some((ctx, dev_label)) = try_create_hw_device(hw_type, candidates) {
                            hw_device_ctx = ctx;
                            hw_pix_fmt = pix_fmt;
                            let mut fmt_box = Box::new(pix_fmt);
                            (*raw).opaque = (&mut *fmt_box as *mut ffmpeg::sys::AVPixelFormat).cast();
                            opaque_fmt = Some(fmt_box);
                            (*raw).thread_count = 1;
                            (*raw).thread_type = 0;
                            (*raw).hw_device_ctx = ffmpeg::sys::av_buffer_ref(hw_device_ctx);
                            (*raw).get_format = Some(get_hw_format);
                            let hw_name = match hw_type {
                                ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA => "NVDEC/CUDA",
                                ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI => "VA-API",
                                ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN => "Vulkan Video",
                                _ => "Hardware",
                            };
                            backend_label = format!("{} ({})", hw_name, dev_label);
                            tracing::info!(
                                "Hardware decoder active: {:?} via {:?} ({})",
                                codec,
                                hw_type,
                                dev_label
                            );
                            break;
                        }
                    }
                }

                if hw_device_ctx.is_null() {
                    tracing::info!("Using CPU software decoder for {:?}", codec);
                    (*raw).thread_count = 4;
                    (*raw).thread_type = 2; // FF_THREAD_SLICE
                }

                let ret = ffmpeg::sys::avcodec_open2(raw, decoder.as_ptr(), std::ptr::null_mut());
                if ret < 0 {
                    ffmpeg::sys::avcodec_free_context(&mut (raw as *mut _));
                    if !hw_device_ctx.is_null() {
                        ffmpeg::sys::av_buffer_unref(&mut hw_device_ctx);
                    }
                    return Err(anyhow::anyhow!("avcodec_open2 failed: error {}", ret));
                }

                let sw_frame = ffmpeg::sys::av_frame_alloc();

                Ok(Self {
                    ctx_ptr: raw,
                    hw_device_ctx,
                    hw_pix_fmt,
                    _opaque_fmt: opaque_fmt,
                    frame: ffmpeg::frame::Video::empty(),
                    sw_frame,
                    backend: backend_label,
                })
            }
        }

        pub fn backend_name(&self) -> &str {
            &self.backend
        }

        pub fn decode_recycled(
            &mut self,
            nal_data: &[u8],
            recycle_buf: Option<(Vec<u8>, Vec<u8>)>,
        ) -> Result<Option<DecodedFrame>> {
            if nal_data.is_empty() {
                return Ok(None);
            }

            unsafe {
                let mut pkt: ffmpeg::sys::AVPacket = std::mem::zeroed();
                pkt.data = nal_data.as_ptr() as *mut u8;
                pkt.size = nal_data.len() as i32;

                if ffmpeg::sys::avcodec_send_packet(self.ctx_ptr, &pkt) < 0 {
                    return Ok(None);
                }

                let frame_ptr = self.frame.as_mut_ptr();
                if ffmpeg::sys::avcodec_receive_frame(self.ctx_ptr, frame_ptr) < 0 {
                    return Ok(None);
                }
            }

            let mut out_frame = unsafe { self.frame.as_ptr() };
            let mut raw_format = unsafe { (*out_frame).format };

            unsafe {
                if self.hw_pix_fmt != ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_NONE
                    && raw_format == self.hw_pix_fmt as i32
                {
                    ffmpeg::sys::av_frame_unref(self.sw_frame);
                    let ret = ffmpeg::sys::av_hwframe_transfer_data(self.sw_frame, self.frame.as_ptr(), 0);
                    if ret < 0 {
                        tracing::error!("Failed to transfer HW frame to CPU memory");
                        return Ok(None);
                    }
                    raw_format = (*self.sw_frame).format;
                    out_frame = self.sw_frame;
                }
            }

            if raw_format != ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_YUV420P as i32
                && raw_format != ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_NV12 as i32
                && raw_format != ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_YUVJ420P as i32
            {
                tracing::warn!("Unexpected pixel format: {}", raw_format);
                return Ok(None);
            }

            unsafe {
                let width = (*out_frame).width as usize;
                let height = (*out_frame).height as usize;
                let y_stride = (*out_frame).linesize[0] as usize;

                if raw_format == ffmpeg::sys::AVPixelFormat::AV_PIX_FMT_NV12 as i32 {
                    let uv_stride = (*out_frame).linesize[1] as usize;
                    let y_size = y_stride * height;
                    let uv_size = uv_stride * (height / 2);

                    let (mut y_data, mut uv_data) = match recycle_buf {
                        Some((mut y, mut uv)) => {
                            y.clear();
                            uv.clear();
                            if y.capacity() < y_size {
                                y.reserve(y_size);
                            }
                            if uv.capacity() < uv_size {
                                uv.reserve(uv_size);
                            }
                            (y, uv)
                        }
                        None => (Vec::with_capacity(y_size), Vec::with_capacity(uv_size)),
                    };

                    y_data.extend_from_slice(std::slice::from_raw_parts((*out_frame).data[0], y_size));
                    uv_data.extend_from_slice(std::slice::from_raw_parts((*out_frame).data[1], uv_size));

                    Ok(Some(DecodedFrame::Nv12 {
                        y_data,
                        y_pitch: y_stride,
                        uv_data,
                        uv_pitch: uv_stride,
                        width: width as u32,
                        height: height as u32,
                    }))
                } else {
                    let u_stride = (*out_frame).linesize[1] as usize;
                    let v_stride = (*out_frame).linesize[2] as usize;
                    let y_size = y_stride * height;
                    let u_size = u_stride * (height / 2);
                    let v_size = v_stride * (height / 2);

                    let mut y_data = vec![0u8; y_size];
                    let mut u_data = vec![0u8; u_size];
                    let mut v_data = vec![0u8; v_size];

                    std::ptr::copy_nonoverlapping((*out_frame).data[0], y_data.as_mut_ptr(), y_size);
                    std::ptr::copy_nonoverlapping((*out_frame).data[1], u_data.as_mut_ptr(), u_size);
                    std::ptr::copy_nonoverlapping((*out_frame).data[2], v_data.as_mut_ptr(), v_size);

                    Ok(Some(DecodedFrame::I420 {
                        y_data,
                        y_pitch: y_stride,
                        u_data,
                        u_pitch: u_stride,
                        v_data,
                        v_pitch: v_stride,
                        width: width as u32,
                        height: height as u32,
                    }))
                }
            }
        }
    }

    impl Drop for VideoDecoder {
        fn drop(&mut self) {
            unsafe {
                ffmpeg::sys::avcodec_free_context(&mut self.ctx_ptr);
                if !self.hw_device_ctx.is_null() {
                    ffmpeg::sys::av_buffer_unref(&mut self.hw_device_ctx);
                }
                if !self.sw_frame.is_null() {
                    ffmpeg::sys::av_frame_free(&mut self.sw_frame);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_ffmpeg::{probe as probe_client_capabilities, VideoDecoder};
