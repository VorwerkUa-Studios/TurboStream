//! Defines `ENCODE_API`, which is a lazy static of [`EncodeAPI`].

use core::ffi::{c_int, c_void};
use std::sync::OnceLock;

#[cfg(not(windows))]
use crate::sys::nvEncodeAPI::{NvEncodeAPICreateInstance, NvEncodeAPIGetMaxSupportedVersion};
use crate::sys::nvEncodeAPI::{
    GUID,
    NVENCAPI_MAJOR_VERSION,
    NVENCAPI_MINOR_VERSION,
    NVENCSTATUS,
    NV_ENCODE_API_FUNCTION_LIST,
    NV_ENCODE_API_FUNCTION_LIST_VER,
    NV_ENC_BUFFER_FORMAT,
    NV_ENC_CAPS_PARAM,
    NV_ENC_CREATE_BITSTREAM_BUFFER,
    NV_ENC_CREATE_INPUT_BUFFER,
    NV_ENC_CREATE_MV_BUFFER,
    NV_ENC_CUSTREAM_PTR,
    NV_ENC_EVENT_PARAMS,
    NV_ENC_INITIALIZE_PARAMS,
    NV_ENC_INPUT_PTR,
    NV_ENC_LOCK_BITSTREAM,
    NV_ENC_LOCK_INPUT_BUFFER,
    NV_ENC_LOOKAHEAD_PIC_PARAMS,
    NV_ENC_MAP_INPUT_RESOURCE,
    NV_ENC_MEONLY_PARAMS,
    NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
    NV_ENC_OUTPUT_PTR,
    NV_ENC_PIC_PARAMS,
    NV_ENC_PRESET_CONFIG,
    NV_ENC_RECONFIGURE_PARAMS,
    NV_ENC_REGISTERED_PTR,
    NV_ENC_REGISTER_RESOURCE,
    NV_ENC_RESTORE_ENCODER_STATE_PARAMS,
    NV_ENC_SEQUENCE_PARAM_PAYLOAD,
    NV_ENC_STAT,
    NV_ENC_TUNING_INFO,
};

static ENCODE_API_ONCE: OnceLock<Result<EncodeAPI, String>> = OnceLock::new();

lazy_static! {
    /// A lazy static for the Encoder API.
    ///
    /// You should not interact with this directly.
    /// [`Encoder`](crate::Encoder) exposes much of the functionality and provides a nicer API.
    pub static ref ENCODE_API: EncodeAPI =
        EncodeAPI::try_get().expect("Failed to load NVIDIA Encode API").clone();
}

// Function type aliases to shorten later definitions.
type OpenEncodeSession = unsafe extern "C" fn(*mut c_void, u32, *mut *mut c_void) -> NVENCSTATUS;
type GetEncodeGUIDCount = unsafe extern "C" fn(*mut c_void, *mut u32) -> NVENCSTATUS;
type GetEncodeGUIDs = unsafe extern "C" fn(*mut c_void, *mut GUID, u32, *mut u32) -> NVENCSTATUS;
type GetInputFormatCount = unsafe extern "C" fn(*mut c_void, GUID, *mut u32) -> NVENCSTATUS;
type GetInputFormats = unsafe extern "C" fn(
    *mut c_void,
    GUID,
    *mut NV_ENC_BUFFER_FORMAT,
    u32,
    *mut u32,
) -> NVENCSTATUS;
type GetEncodeCaps =
    unsafe extern "C" fn(*mut c_void, GUID, *mut NV_ENC_CAPS_PARAM, *mut c_int) -> NVENCSTATUS;
type GetEncodePresetCount = unsafe extern "C" fn(*mut c_void, GUID, *mut u32) -> NVENCSTATUS;
type GetEncodePresetGUIDs =
    unsafe extern "C" fn(*mut c_void, GUID, *mut GUID, u32, *mut u32) -> NVENCSTATUS;
type GetEncodeProfileGUIDCount = GetEncodePresetCount;
type GetEncodeProfileGUIDs = GetEncodePresetGUIDs;
type GetEncodePresetConfig =
    unsafe extern "C" fn(*mut c_void, GUID, GUID, *mut NV_ENC_PRESET_CONFIG) -> NVENCSTATUS;
type GetEncodePresetConfigEx = unsafe extern "C" fn(
    *mut c_void,
    GUID,
    GUID,
    NV_ENC_TUNING_INFO,
    *mut NV_ENC_PRESET_CONFIG,
) -> NVENCSTATUS;
type InitializeEncoder =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_INITIALIZE_PARAMS) -> NVENCSTATUS;
type CreateInputBuffer =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_INPUT_BUFFER) -> NVENCSTATUS;
type DestroyInputBuffer = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> NVENCSTATUS;
type CreateBitstreamBuffer =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> NVENCSTATUS;
type DestroyBitstreamBuffer = unsafe extern "C" fn(*mut c_void, NV_ENC_OUTPUT_PTR) -> NVENCSTATUS;
type EncodePicture = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_PIC_PARAMS) -> NVENCSTATUS;
type LockBitstream = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_BITSTREAM) -> NVENCSTATUS;
type UnlockBitstream = unsafe extern "C" fn(*mut c_void, NV_ENC_OUTPUT_PTR) -> NVENCSTATUS;
type LockInputBuffer =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_INPUT_BUFFER) -> NVENCSTATUS;
type UnlockInputBuffer = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> NVENCSTATUS;
type GetEncodeStats = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_STAT) -> NVENCSTATUS;
type GetSequenceParams =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_SEQUENCE_PARAM_PAYLOAD) -> NVENCSTATUS;
type RegisterAsyncEvent =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_EVENT_PARAMS) -> NVENCSTATUS;
type UnregisterAsyncEvent =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_EVENT_PARAMS) -> NVENCSTATUS;
type MapInputResource =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_MAP_INPUT_RESOURCE) -> NVENCSTATUS;
type UnmapInputResource = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> NVENCSTATUS;
type DestroyEncoder = unsafe extern "C" fn(encoder: *mut c_void) -> NVENCSTATUS;
type InvalidateRefFrames = unsafe extern "C" fn(*mut c_void, u64) -> NVENCSTATUS;
type OpenEncodeSessionEx = unsafe extern "C" fn(
    *mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
    *mut *mut c_void,
) -> NVENCSTATUS;
type RegisterResource =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_REGISTER_RESOURCE) -> NVENCSTATUS;
type UnregisterResource = unsafe extern "C" fn(*mut c_void, NV_ENC_REGISTERED_PTR) -> NVENCSTATUS;
type ReconfigureEncoder =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_RECONFIGURE_PARAMS) -> NVENCSTATUS;
type CreateMVBuffer =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_MV_BUFFER) -> NVENCSTATUS;
type DestroyMVBuffer = unsafe extern "C" fn(*mut c_void, NV_ENC_OUTPUT_PTR) -> NVENCSTATUS;
type RunMotionEstimationOnly =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_MEONLY_PARAMS) -> NVENCSTATUS;
type GetLastErrorString = unsafe extern "C" fn(encoder: *mut c_void) -> *const ::core::ffi::c_char;
type SetIOCudaStreams =
    unsafe extern "C" fn(*mut c_void, NV_ENC_CUSTREAM_PTR, NV_ENC_CUSTREAM_PTR) -> NVENCSTATUS;
type GetSequenceParamEx = unsafe extern "C" fn(
    *mut c_void,
    *mut NV_ENC_INITIALIZE_PARAMS,
    *mut NV_ENC_SEQUENCE_PARAM_PAYLOAD,
) -> NVENCSTATUS;
type RestoreEncoderState =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_RESTORE_ENCODER_STATE_PARAMS) -> NVENCSTATUS;
type LookaheadPicture =
    unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOOKAHEAD_PIC_PARAMS) -> NVENCSTATUS;

/// An instance of the `NvEncodeAPI` interface, containing function pointers
/// which should be used to interface with the rest of the Encoder API.
#[allow(dead_code, missing_docs)]
#[derive(Debug, Clone)]
pub struct EncodeAPI {
    #[doc(alias = "NvEncOpenEncodeSession")]
    pub open_encode_session: OpenEncodeSession,
    #[doc(alias = "NvEncOpenEncodeSessionEx")]
    pub open_encode_session_ex: OpenEncodeSessionEx,
    #[doc(alias = "NvEncInitializeEncoder")]
    pub initialize_encoder: InitializeEncoder,
    #[doc(alias = "NvEncReconfigureEncoder")]
    pub reconfigure_encoder: ReconfigureEncoder,
    #[doc(alias = "NvEncDestroyEncoder")]
    pub destroy_encoder: DestroyEncoder,
    #[doc(alias = "NvEncGetEncodeGuidCount")]
    pub get_encode_guid_count: GetEncodeGUIDCount,
    #[doc(alias = "NvEncGetEncodeGUIDs")]
    pub get_encode_guids: GetEncodeGUIDs,
    #[doc(alias = "NvEncGetEncodeProfileGuidCount")]
    pub get_encode_profile_guid_count: GetEncodeProfileGUIDCount,
    #[doc(alias = "NvEncGetEncodeProfileGUIDs")]
    pub get_encode_profile_guids: GetEncodeProfileGUIDs,
    #[doc(alias = "NvEncGetInputFormatCount")]
    pub get_input_format_count: GetInputFormatCount,
    #[doc(alias = "NvEncGetInputFormats")]
    pub get_input_formats: GetInputFormats,
    #[doc(alias = "NvEncGetEncodePresetCount")]
    pub get_encode_preset_count: GetEncodePresetCount,
    #[doc(alias = "NvEncGetEncodePresetGUIDs")]
    pub get_encode_preset_guids: GetEncodePresetGUIDs,
    #[doc(alias = "NvEncGetEncodePresetConfig")]
    pub get_encode_preset_config: GetEncodePresetConfig,
    #[doc(alias = "NvEncGetEncodePresetConfigEx")]
    pub get_encode_preset_config_ex: GetEncodePresetConfigEx,
    #[doc(alias = "NvEncGetEncodeCaps")]
    pub get_encode_caps: GetEncodeCaps,
    #[doc(alias = "NvEncCreateInputBuffer")]
    pub create_input_buffer: CreateInputBuffer,
    #[doc(alias = "NvEncDestroyInputBuffer")]
    pub destroy_input_buffer: DestroyInputBuffer,
    #[doc(alias = "NvLockInputBuffer")]
    pub lock_input_buffer: LockInputBuffer,
    #[doc(alias = "NvUnlockInputBuffer")]
    pub unlock_input_buffer: UnlockInputBuffer,
    #[doc(alias = "NvEncCreateBitstreamBuffer")]
    pub create_bitstream_buffer: CreateBitstreamBuffer,
    #[doc(alias = "NvEncDestroyBitstreamBuffer")]
    pub destroy_bitstream_buffer: DestroyBitstreamBuffer,
    #[doc(alias = "NvEncLockBitstream")]
    pub lock_bitstream: LockBitstream,
    #[doc(alias = "NvEncUnlockBitstream")]
    pub unlock_bitstream: UnlockBitstream,
    #[doc(alias = "NvEncMapInputResource")]
    pub map_input_resource: MapInputResource,
    #[doc(alias = "NvEncUnmapInputResource")]
    pub unmap_input_resource: UnmapInputResource,
    #[doc(alias = "NvEncRegisterResource")]
    pub register_resource: RegisterResource,
    #[doc(alias = "NvEncUnregisterResource")]
    pub unregister_resource: UnregisterResource,
    #[doc(alias = "NvEncCreateMVBuffer")]
    pub create_mv_buffer: CreateMVBuffer,
    #[doc(alias = "NvEncDestroyMVBuffer")]
    pub destroy_mv_buffer: DestroyMVBuffer,
    #[doc(alias = "NvEncEncodePicture")]
    pub encode_picture: EncodePicture,
    #[doc(alias = "NvEncGetEncodeStats")]
    pub get_encode_stats: GetEncodeStats,
    #[doc(alias = "NvEncGetSequenceParams")]
    pub get_sequence_params: GetSequenceParams,
    #[doc(alias = "NvEncGetSequenceParamEx")]
    pub get_sequence_param_ex: GetSequenceParamEx,
    #[doc(alias = "NvEncRegisterAsyncEvent")]
    pub register_async_event: RegisterAsyncEvent,
    #[doc(alias = "NvEncUnregisterAsyncEvent")]
    pub unregister_async_event: UnregisterAsyncEvent,
    #[doc(alias = "NvEncInvalidateRefFrames")]
    pub invalidate_ref_frames: InvalidateRefFrames,
    #[doc(alias = "NvEncRunMotionEstimationOnly")]
    pub run_motion_estimation_only: RunMotionEstimationOnly,
    #[doc(alias = "NvEncGetLastErrorString")]
    pub get_last_error_string: GetLastErrorString,
    #[doc(alias = "NvEncSetIOCudaStreams")]
    pub set_io_cuda_streams: SetIOCudaStreams,
    #[doc(alias = "NvEncRestoreEncoderState")]
    pub restore_encoder_state: RestoreEncoderState,
    #[doc(alias = "NvEncLookaheadPicture")]
    pub lookahead_picture: LookaheadPicture,
}

fn check_versions_match(max_supported_version: u32) -> Result<(), String> {
    let major_version = max_supported_version >> 4;
    let minor_version = max_supported_version & 0b1111;
    if (major_version, minor_version) < (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION) {
        return Err(format!(
            "NVIDIA driver supports NVENC API {}.{}, but TurboStream requires >= {}.{}",
            major_version, minor_version, NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn load_nvenc_entry_points() -> Result<
    (
        unsafe extern "C" fn(*mut u32) -> NVENCSTATUS,
        unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS,
    ),
    String,
> {
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    }

    unsafe {
        let module = LoadLibraryA(b"nvEncodeAPI64.dll\0".as_ptr());
        if module.is_null() {
            return Err("nvEncodeAPI64.dll not found (no NVIDIA driver installed)".to_string());
        }
        let get_max_ptr = GetProcAddress(module, b"NvEncodeAPIGetMaxSupportedVersion\0".as_ptr());
        let create_ptr = GetProcAddress(module, b"NvEncodeAPICreateInstance\0".as_ptr());
        if get_max_ptr.is_null() || create_ptr.is_null() {
            return Err("nvEncodeAPI64.dll is missing required NVENC exports".to_string());
        }
        let get_max: unsafe extern "C" fn(*mut u32) -> NVENCSTATUS =
            std::mem::transmute(get_max_ptr);
        let create_inst: unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS =
            std::mem::transmute(create_ptr);
        Ok((get_max, create_inst))
    }
}

#[cfg(not(windows))]
fn load_nvenc_entry_points() -> Result<
    (
        unsafe extern "C" fn(*mut u32) -> NVENCSTATUS,
        unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS,
    ),
    String,
> {
    Ok((NvEncodeAPIGetMaxSupportedVersion, NvEncodeAPICreateInstance))
}

impl EncodeAPI {
    /// Attempt to dynamically load and initialize the NVENC Encode API.
    /// Returns an `Err` instead of panicking when no NVIDIA driver is present.
    pub fn try_get() -> Result<&'static Self, String> {
        ENCODE_API_ONCE
            .get_or_init(Self::try_new)
            .as_ref()
            .map_err(Clone::clone)
    }

    fn try_new() -> Result<Self, String> {
        const MSG: &str = "The API instance should populate the whole function list.";

        let (get_max_ver, create_instance) = load_nvenc_entry_points()?;

        let mut version = 0;
        unsafe { get_max_ver(&mut version) }
            .result_without_string()
            .map_err(|e| format!("NvEncodeAPIGetMaxSupportedVersion failed: {e}"))?;
        check_versions_match(version)?;

        let mut function_list = NV_ENCODE_API_FUNCTION_LIST {
            version: NV_ENCODE_API_FUNCTION_LIST_VER,
            ..Default::default()
        };
        unsafe { create_instance(&mut function_list) }
            .result_without_string()
            .map_err(|e| format!("NvEncodeAPICreateInstance failed: {e}"))?;

        Ok(Self {
            open_encode_session: function_list.nvEncOpenEncodeSession.ok_or(MSG)?,
            open_encode_session_ex: function_list.nvEncOpenEncodeSessionEx.ok_or(MSG)?,
            initialize_encoder: function_list.nvEncInitializeEncoder.ok_or(MSG)?,
            reconfigure_encoder: function_list.nvEncReconfigureEncoder.ok_or(MSG)?,
            destroy_encoder: function_list.nvEncDestroyEncoder.ok_or(MSG)?,
            get_encode_guid_count: function_list.nvEncGetEncodeGUIDCount.ok_or(MSG)?,
            get_encode_guids: function_list.nvEncGetEncodeGUIDs.ok_or(MSG)?,
            get_encode_profile_guid_count: function_list.nvEncGetEncodeProfileGUIDCount.ok_or(MSG)?,
            get_encode_profile_guids: function_list.nvEncGetEncodeProfileGUIDs.ok_or(MSG)?,
            get_input_format_count: function_list.nvEncGetInputFormatCount.ok_or(MSG)?,
            get_input_formats: function_list.nvEncGetInputFormats.ok_or(MSG)?,
            get_encode_preset_count: function_list.nvEncGetEncodePresetCount.ok_or(MSG)?,
            get_encode_preset_guids: function_list.nvEncGetEncodePresetGUIDs.ok_or(MSG)?,
            get_encode_preset_config: function_list.nvEncGetEncodePresetConfig.ok_or(MSG)?,
            get_encode_preset_config_ex: function_list.nvEncGetEncodePresetConfigEx.ok_or(MSG)?,
            get_encode_caps: function_list.nvEncGetEncodeCaps.ok_or(MSG)?,
            create_input_buffer: function_list.nvEncCreateInputBuffer.ok_or(MSG)?,
            destroy_input_buffer: function_list.nvEncDestroyInputBuffer.ok_or(MSG)?,
            lock_input_buffer: function_list.nvEncLockInputBuffer.ok_or(MSG)?,
            unlock_input_buffer: function_list.nvEncUnlockInputBuffer.ok_or(MSG)?,
            create_bitstream_buffer: function_list.nvEncCreateBitstreamBuffer.ok_or(MSG)?,
            destroy_bitstream_buffer: function_list.nvEncDestroyBitstreamBuffer.ok_or(MSG)?,
            lock_bitstream: function_list.nvEncLockBitstream.ok_or(MSG)?,
            unlock_bitstream: function_list.nvEncUnlockBitstream.ok_or(MSG)?,
            map_input_resource: function_list.nvEncMapInputResource.ok_or(MSG)?,
            unmap_input_resource: function_list.nvEncUnmapInputResource.ok_or(MSG)?,
            register_resource: function_list.nvEncRegisterResource.ok_or(MSG)?,
            unregister_resource: function_list.nvEncUnregisterResource.ok_or(MSG)?,
            create_mv_buffer: function_list.nvEncCreateMVBuffer.ok_or(MSG)?,
            destroy_mv_buffer: function_list.nvEncDestroyMVBuffer.ok_or(MSG)?,
            encode_picture: function_list.nvEncEncodePicture.ok_or(MSG)?,
            get_encode_stats: function_list.nvEncGetEncodeStats.ok_or(MSG)?,
            get_sequence_params: function_list.nvEncGetSequenceParams.ok_or(MSG)?,
            get_sequence_param_ex: function_list.nvEncGetSequenceParamEx.ok_or(MSG)?,
            register_async_event: function_list.nvEncRegisterAsyncEvent.ok_or(MSG)?,
            unregister_async_event: function_list.nvEncUnregisterAsyncEvent.ok_or(MSG)?,
            invalidate_ref_frames: function_list.nvEncInvalidateRefFrames.ok_or(MSG)?,
            run_motion_estimation_only: function_list.nvEncRunMotionEstimationOnly.ok_or(MSG)?,
            get_last_error_string: function_list.nvEncGetLastErrorString.ok_or(MSG)?,
            set_io_cuda_streams: function_list.nvEncSetIOCudaStreams.ok_or(MSG)?,
            restore_encoder_state: function_list.nvEncRestoreEncoderState.ok_or(MSG)?,
            lookahead_picture: function_list.nvEncLookaheadPicture.ok_or(MSG)?,
        })
    }
}
