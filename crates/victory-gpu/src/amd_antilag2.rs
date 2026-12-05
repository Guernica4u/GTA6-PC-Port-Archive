//! AMD FidelityFX Anti-Lag 2.0's public D3D12 driver-extension API.
//!
//! The small FFI below follows `Kits/OpenSource/amd/antilag2/ffx_antilag2_dx12.h`
//! from AMD's FidelityFX SDK. The SDK's `Update` call is made immediately
//! before the title reads a GameInput reading; frame-end markers are sent
//! immediately before the host presents that frame.
//!
//! Copyright (c) 2024 Advanced Micro Devices, Inc. All rights reserved.
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//! The above copyright notice and this permission notice shall be included in
//! all copies or substantial portions of the Software.
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
//! THE SOFTWARE.

use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{S_FALSE, S_OK};
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::core::{GUID, HRESULT, Interface, PCSTR};

const ANTI_LAG_IID: GUID = GUID::from_u128(0x4408_5fbe_e839_40c5_bf38_0ebc_5ab4_d0a6);
const MODE_ENABLED: u32 = 1;
const MODE_DISABLED: u32 = 2;
const SIGNAL_FRAMEGEN_FRAME_TYPE: u32 = 1 << 2;
const SIGNAL_END_OF_FRAME_INDEX: u32 = 1 << 5;

#[repr(C)]
struct AntiLagApi {
    vtable: *const AntiLagApiVtable,
}

#[repr(C)]
struct AntiLagApiVtable {
    query_interface:
        unsafe extern "system" fn(*mut AntiLagApi, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut AntiLagApi) -> u32,
    release: unsafe extern "system" fn(*mut AntiLagApi) -> u32,
    update: unsafe extern "system" fn(*mut AntiLagApi, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct ApiDataV1 {
    size: u32,
    version: u32,
    mode: u32,
    control_string: *const c_char,
    control_string_length: u32,
    max_fps: u32,
}

#[repr(C)]
struct ApiDataV2 {
    size: u32,
    version: u32,
    flags: u32,
    frame_index: u64,
    reserved: [u64; 19],
}

const _: () = assert!(size_of::<ApiDataV1>() == 32);
const _: () = assert!(size_of::<ApiDataV2>() == 176);

struct State {
    api: *mut AntiLagApi,
    enabled: bool,
    max_fps: u32,
    last_frame: Option<u64>,
    failed: bool,
}

// The SDK shares this interface between the input and presentation threads;
// its blocking input-pacing call must never hold STATE's mutex.
unsafe impl Send for State {}

impl Drop for State {
    fn drop(&mut self) {
        if !self.api.is_null() {
            // SAFETY: this is the live interface returned by the AMD driver.
            unsafe { ((*(*self.api).vtable).release)(self.api) };
        }
    }
}

static STATE: OnceLock<Mutex<Option<State>>> = OnceLock::new();

fn requested() -> bool {
    std::env::var("VICTORY_AMD_ANTILAG2").as_deref() == Ok("1")
}

fn state() -> &'static Mutex<Option<State>> {
    STATE.get_or_init(|| Mutex::new(None))
}

/// Initialize once the host D3D12 device has been created.
pub(crate) fn initialize(device: &ID3D12Device) {
    if !requested() {
        return;
    }

    let mut slot = state().lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        return;
    }
    match create_state(device) {
        Ok(api) => {
            *slot = Some(api);
            tracing::info!("AMD Anti-Lag 2.0 driver API initialized");
        }
        Err(reason) => {
            tracing::warn!(%reason, "AMD Anti-Lag 2.0 was requested but could not be initialized")
        }
    }
}

fn create_state(device: &ID3D12Device) -> Result<State, String> {
    if !crate::indirect::amd(device) {
        return Err("the selected D3D12 adapter is not AMD".to_owned());
    }

    let module = unsafe { GetModuleHandleA(PCSTR(b"amdxc64.dll\0".as_ptr())) }
        .map_err(|e| format!("AMD D3D12 driver module amdxc64.dll is not loaded: {e}"))?;
    let procedure =
        unsafe { GetProcAddress(module, PCSTR(b"AmdExtD3DCreateInterface\0".as_ptr())) }
            .ok_or_else(|| {
                "AMD D3D12 driver does not export AmdExtD3DCreateInterface".to_owned()
            })?;
    type CreateInterface =
        unsafe extern "C" fn(*mut c_void, *const GUID, *mut *mut AntiLagApi) -> HRESULT;
    // The exported SDK entry point is __cdecl; GetProcAddress exposes a
    // generic system-call pointer, so restore the documented function type.
    let create: CreateInterface = unsafe { std::mem::transmute(procedure) };
    let mut api = std::ptr::null_mut();
    let result = unsafe { create(device.as_raw(), &ANTI_LAG_IID, &mut api) };
    if result != S_OK || api.is_null() {
        if !api.is_null() {
            // SAFETY: the extension returned a non-null COM interface pointer.
            unsafe { ((*(*api).vtable).release)(api) };
        }
        return Err(format!(
            "AMD Anti-Lag 2.0 interface creation failed: {:#010x}",
            result.0
        ));
    }

    let mut disabled = ApiDataV1 {
        size: size_of::<ApiDataV1>() as u32,
        version: 1,
        mode: MODE_DISABLED,
        control_string: std::ptr::null(),
        control_string_length: 0,
        max_fps: 0,
    };
    let result =
        unsafe { ((*(*api).vtable).update)(api, (&mut disabled as *mut ApiDataV1).cast()) };
    if result.0 < 0 {
        // SAFETY: this is the live interface returned by the AMD driver.
        unsafe { ((*(*api).vtable).release)(api) };
        return Err(format!(
            "AMD Anti-Lag 2.0 initialization failed: {:#010x}",
            result.0
        ));
    }

    Ok(State {
        api,
        enabled: false,
        max_fps: 0,
        last_frame: None,
        failed: false,
    })
}

fn max_fps_for_interval(interval_ms: Option<f32>) -> u32 {
    let Some(ms) = interval_ms.filter(|ms| ms.is_finite() && *ms > 0.0) else {
        return 0;
    };
    (1000.0 / f64::from(ms))
        .round()
        .clamp(1.0, f64::from(u32::MAX)) as u32
}

fn configured_max_fps() -> u32 {
    let interval = crate::live::FRAME_INTERVAL_SET
        .get()
        .then(|| crate::live::FRAME_INTERVAL_MS.get());
    max_fps_for_interval(interval)
}

/// Ask the AMD driver to pace immediately before this frame's input is read.
pub fn before_input() {
    if !requested() {
        return;
    }
    let frame = crate::frame::current();
    let max_fps = configured_max_fps();
    let (api, update_settings) = {
        let mut slot = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = slot.as_mut() else { return };
        if state.failed {
            return;
        }
        if state.last_frame == Some(frame) && state.enabled && state.max_fps == max_fps {
            return;
        }
        let update_settings = !state.enabled || state.max_fps != max_fps;
        state.last_frame = Some(frame);
        if update_settings {
            state.enabled = true;
            state.max_fps = max_fps;
        }
        (state.api, update_settings)
    };

    if update_settings {
        let mut settings = ApiDataV1 {
            size: size_of::<ApiDataV1>() as u32,
            version: 1,
            mode: MODE_ENABLED,
            control_string: std::ptr::null(),
            control_string_length: 0,
            max_fps,
        };
        let result =
            unsafe { ((*(*api).vtable).update)(api, (&mut settings as *mut ApiDataV1).cast()) };
        if result.0 < 0 {
            disable_after_failure(result, "AMD Anti-Lag 2.0 rejected its settings");
            return;
        }
    }

    let result = unsafe { ((*(*api).vtable).update)(api, std::ptr::null_mut()) };
    if result != S_OK && result != S_FALSE {
        disable_after_failure(result, "AMD Anti-Lag 2.0 input pacing failed");
    }
}

/// Tell the driver that the title's rendering work for this frame is complete.
pub fn mark_end_of_frame_rendering() {
    send_frame_marker(
        SIGNAL_END_OF_FRAME_INDEX,
        "AMD Anti-Lag 2.0 frame marker failed",
    );
}

/// Mark a frame immediately before presentation, including its interpolation type.
pub fn set_framegen_frame_type(interpolated: bool) {
    send_frame_marker(
        SIGNAL_FRAMEGEN_FRAME_TYPE | (u32::from(interpolated) << 3),
        "AMD Anti-Lag 2.0 frame-type marker failed",
    );
}

fn send_frame_marker(flags: u32, message: &'static str) {
    let api = {
        let slot = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = slot.as_ref() else { return };
        if state.failed || !state.enabled {
            return;
        }
        state.api
    };
    let mut marker = ApiDataV2 {
        size: size_of::<ApiDataV2>() as u32,
        version: 2,
        flags,
        frame_index: 0,
        reserved: [0; 19],
    };
    let result = unsafe { ((*(*api).vtable).update)(api, (&mut marker as *mut ApiDataV2).cast()) };
    if result.0 < 0 {
        disable_after_failure(result, message);
    }
}

fn disable_after_failure(result: HRESULT, message: &'static str) {
    if let Some(state) = state().lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        state.failed = true;
    }
    tracing::warn!(status = format_args!("{:#010x}", result.0), "{message}");
}

#[cfg(test)]
mod tests {
    use super::{ApiDataV1, ApiDataV2, max_fps_for_interval};

    #[test]
    fn amd_antilag_fps_uses_the_configured_cap_or_zero_when_uncapped() {
        assert_eq!(max_fps_for_interval(Some(33.333)), 30);
        assert_eq!(max_fps_for_interval(Some(16.667)), 60);
        assert_eq!(max_fps_for_interval(Some(0.0)), 0);
        assert_eq!(max_fps_for_interval(None), 0);
    }

    #[test]
    fn amd_antilag_sdk_data_matches_its_public_abi_sizes() {
        assert_eq!(std::mem::size_of::<ApiDataV1>(), 32);
        assert_eq!(std::mem::size_of::<ApiDataV2>(), 176);
    }
}
