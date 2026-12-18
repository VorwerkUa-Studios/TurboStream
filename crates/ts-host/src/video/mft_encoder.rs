use crate::video::{EncodedFrame, VideoEncoder};
use anyhow::{anyhow, Result};
use ts_protocol::VideoCodec;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, IMFSample, IMFTransform, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFTEnumEx, MFVideoFormat_H264,
    MFVideoFormat_HEVC, MFVideoFormat_NV12, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_REGISTER_TYPE_INFO,
    MF_API_VERSION, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MFMediaType_Video,
    MFSampleExtension_CleanPoint, MFSTARTUP_LITE,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

pub fn probe_mft_codecs() -> Vec<VideoCodec> {
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_API_VERSION, MFSTARTUP_LITE).is_err() {
            return out;
        }
        // Only advertise synchronous MFT encoders that we can drive without async event locks.
        // Prioritize hardware MFTs over software ones.
        let sync_hw = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
        let sync_sw = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
        if has_mft_encoder(MFVideoFormat_HEVC, sync_hw)
            || has_mft_encoder(MFVideoFormat_HEVC, sync_sw)
        {
            out.push(VideoCodec::Hevc);
        }
        if has_mft_encoder(MFVideoFormat_H264, sync_hw)
            || has_mft_encoder(MFVideoFormat_H264, sync_sw)
        {
            out.push(VideoCodec::H264);
        }
    }
    out
}

unsafe fn has_mft_encoder(
    subtype: windows::core::GUID,
    flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG,
) -> bool {
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let mut activate: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;

    let ok = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&out_info),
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

pub struct MftEncoder {
    transform: IMFTransform,
    width: u32,
    height: u32,
    codec: VideoCodec,
    nv12_buf: Vec<u8>,
    frame_index: u64,
    fps: u32,
}

unsafe impl Send for MftEncoder {}

impl MftEncoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_mbps: u32, codec: VideoCodec) -> Result<Self> {
        let actual_codec = match codec {
            VideoCodec::Av1 => {
                return Err(anyhow!(
                    "Windows MFT fallback does not support AV1 encoding; use H.264/HEVC or NVENC"
                ));
            }
            VideoCodec::Hevc => VideoCodec::Hevc,
            VideoCodec::H264 | VideoCodec::Auto => VideoCodec::H264,
        };
        let subtype = match actual_codec {
            VideoCodec::Hevc => MFVideoFormat_HEVC,
            _ => MFVideoFormat_H264,
        };

        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_API_VERSION, MFSTARTUP_LITE)?;

            let out_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype,
            };
            // Prefer synchronous hardware MFT first, then synchronous software MFT.
            // Async MFTs require MF_TRANSFORM_ASYNC_UNLOCK + IMFMediaEventGenerator loop.
            let mut activate: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            let hw_flags =
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
            let _ = MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                hw_flags,
                None,
                Some(&out_info),
                &mut activate,
                &mut count,
            );
            if count == 0 || activate.is_null() {
                if !activate.is_null() {
                    CoTaskMemFree(Some(activate as *const _));
                    activate = std::ptr::null_mut();
                }
                let sw_flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    sw_flags,
                    None,
                    Some(&out_info),
                    &mut activate,
                    &mut count,
                )?;
            }

            if count == 0 || activate.is_null() {
                return Err(anyhow!("No Windows Media Foundation encoder found for {:?}", actual_codec));
            }

            let mut selected_mft: Option<IMFTransform> = None;
            let slice = std::slice::from_raw_parts_mut(activate, count as usize);
            for item in slice.iter_mut() {
                if selected_mft.is_none() {
                    if let Some(act) = item {
                        if let Ok(t) = act.ActivateObject::<IMFTransform>() {
                            selected_mft = Some(t);
                        }
                    }
                }
                *item = None;
            }
            CoTaskMemFree(Some(activate as *const _));

            let transform = selected_mft.ok_or_else(|| anyhow!("Failed to activate MFT encoder"))?;

            // Configure output type
            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_mbps.max(1) * 1_000_000)?;
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?; // Progressive
            if actual_codec == VideoCodec::H264 {
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, 77); // Main profile
            }
            transform.SetOutputType(0, &out_type, 0)?;

            // Configure NV12 input type
            let in_type = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1))?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?;
            transform.SetInputType(0, &in_type, 0)?;

            let _ = transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            let nv12_len = (width * height * 3 / 2) as usize;
            tracing::info!(
                "Windows MFT fallback encoder ready: {}x{} @ {}fps, {}Mbps ({:?})",
                width,
                height,
                fps,
                bitrate_mbps,
                actual_codec
            );

            Ok(Self {
                transform,
                width,
                height,
                codec: actual_codec,
                nv12_buf: vec![0u8; nv12_len],
                frame_index: 0,
                fps: fps.max(1),
            })
        }
    }
}

impl VideoEncoder for MftEncoder {
    fn encode_frame_bgra(&mut self, bgra_data: &[u8], _force_idr: bool) -> Result<EncodedFrame> {
        bgra_to_nv12(bgra_data, self.width as usize, self.height as usize, &mut self.nv12_buf);

        unsafe {
            let sample: IMFSample = MFCreateSample()?;
            let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(self.nv12_buf.len() as u32)?;
            let mut ptr = std::ptr::null_mut();
            let mut max_len = 0u32;
            buffer.Lock(&mut ptr, Some(&mut max_len), None)?;
            std::ptr::copy_nonoverlapping(self.nv12_buf.as_ptr(), ptr, self.nv12_buf.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(self.nv12_buf.len() as u32)?;
            sample.AddBuffer(&buffer)?;

            let dur_100ns = 10_000_000i64 / self.fps as i64;
            let pts_100ns = (self.frame_index as i64) * dur_100ns;
            sample.SetSampleTime(pts_100ns)?;
            sample.SetSampleDuration(dur_100ns)?;

            self.transform.ProcessInput(0, &sample, 0)?;
            self.frame_index += 1;

            let mut out_data = Vec::new();
            let mut is_keyframe = self.frame_index == 1;

            loop {
                let out_info = self.transform.GetOutputStreamInfo(0)?;
                let out_sample = MFCreateSample()?;
                let out_buf = MFCreateMemoryBuffer(out_info.cbSize.max(512 * 1024))?;
                out_sample.AddBuffer(&out_buf)?;

                let mut output_buffers = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: std::mem::ManuallyDrop::new(Some(out_sample)),
                    dwStatus: 0,
                    pEvents: std::mem::ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let res = self.transform.ProcessOutput(0, &mut output_buffers, &mut status);
                let extracted_sample = std::mem::ManuallyDrop::take(&mut output_buffers[0].pSample);
                let _ = std::mem::ManuallyDrop::take(&mut output_buffers[0].pEvents);

                match res {
                    Ok(()) => {
                        if let Some(s) = extracted_sample {
                            if s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 {
                                is_keyframe = true;
                            }
                            let buf = s.ConvertToContiguousBuffer()?;
                            let mut p = std::ptr::null_mut();
                            let mut cur_len = 0u32;
                            buf.Lock(&mut p, None, Some(&mut cur_len))?;
                            let slice = std::slice::from_raw_parts(p, cur_len as usize);
                            out_data.extend_from_slice(slice);
                            buf.Unlock()?;
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        if let Ok(new_type) = self.transform.GetOutputAvailableType(0, 0) {
                            let _ = self.transform.SetOutputType(0, &new_type, 0);
                        }
                        continue;
                    }
                    Err(e) => return Err(anyhow!("MFT ProcessOutput error: {}", e)),
                }
            }

            Ok(EncodedFrame {
                data: out_data,
                is_keyframe,
            })
        }
    }

    fn codec(&self) -> VideoCodec {
        self.codec
    }

    fn backend_name(&self) -> &'static str {
        "Windows Media Foundation"
    }
}

/// Single-pass cache-friendly BT.601 BGRA -> NV12 conversion.
/// Processes 2x2 pixel blocks together so the framebuffer is read once instead of twice.
fn bgra_to_nv12(bgra: &[u8], w: usize, h: usize, nv12: &mut [u8]) {
    let y_size = w * h;
    let (y_plane, uv_plane) = nv12.split_at_mut(y_size);
    let bgra_stride = w * 4;
    let even_h = h & !1;
    let even_w = w & !1;

    for y in (0..even_h).step_by(2) {
        let row0 = &bgra[y * bgra_stride..(y + 1) * bgra_stride];
        let row1 = &bgra[(y + 1) * bgra_stride..(y + 2) * bgra_stride];
        let y_row0 = &mut y_plane[y * w..(y + 1) * w];
        let y_row1 = &mut y_plane[(y + 1) * w..(y + 2) * w];
        let uv_row = &mut uv_plane[(y / 2) * w..(y / 2 + 1) * w];

        for x in (0..even_w).step_by(2) {
            let p = x * 4;
            let b00 = row0[p] as i32;
            let g00 = row0[p + 1] as i32;
            let r00 = row0[p + 2] as i32;

            let b01 = row0[p + 4] as i32;
            let g01 = row0[p + 5] as i32;
            let r01 = row0[p + 6] as i32;

            let b10 = row1[p] as i32;
            let g10 = row1[p + 1] as i32;
            let r10 = row1[p + 2] as i32;

            let b11 = row1[p + 4] as i32;
            let g11 = row1[p + 5] as i32;
            let r11 = row1[p + 6] as i32;

            y_row0[x] = (((66 * r00 + 129 * g00 + 25 * b00 + 128) >> 8) + 16).clamp(0, 255) as u8;
            y_row0[x + 1] = (((66 * r01 + 129 * g01 + 25 * b01 + 128) >> 8) + 16).clamp(0, 255) as u8;
            y_row1[x] = (((66 * r10 + 129 * g10 + 25 * b10 + 128) >> 8) + 16).clamp(0, 255) as u8;
            y_row1[x + 1] = (((66 * r11 + 129 * g11 + 25 * b11 + 128) >> 8) + 16).clamp(0, 255) as u8;

            // Average chroma over the 2x2 block to reduce color aliasing on text and UI edges.
            let r_avg = (r00 + r01 + r10 + r11 + 2) >> 2;
            let g_avg = (g00 + g01 + g10 + g11 + 2) >> 2;
            let b_avg = (b00 + b01 + b10 + b11 + 2) >> 2;

            uv_row[x] = (((-38 * r_avg - 74 * g_avg + 112 * b_avg + 128) >> 8) + 128).clamp(0, 255) as u8;
            uv_row[x + 1] = (((112 * r_avg - 94 * g_avg - 18 * b_avg + 128) >> 8) + 128).clamp(0, 255) as u8;
        }
    }
}
