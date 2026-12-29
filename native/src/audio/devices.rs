//! 音频设备切换、全局麦克风静音与蓝牙外设电量探测：
//! - 通过 `IMMDeviceEnumerator` 枚举活动播放设备；
//! - 通过 Windows `IPolicyConfig` COM 接口一键切换默认音频输出设备；
//! - 通过默认采集端点 `IAudioEndpointVolume` 读写全局麦克风静音状态；
//! - 通过 `SetupDiGetClassDevsW` + `DEVPKEY_Bluetooth_Battery` 读取已连蓝牙外设电量。
use std::ffi::c_void;
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::*,
            Properties::{DEVPROPTYPE, DEVPROP_TYPE_BYTE},
        },
        Foundation::{DEVPROPKEY, PROPERTYKEY},
        Media::Audio::{
            DEVICE_STATE_ACTIVE, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
            MMDeviceEnumerator, eCapture, eCommunications, eConsole, eMultimedia, eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize, STGM_READ,
        },
    },
    core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothBattery {
    pub name: String,
    pub percent: u8,
}

const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

// IPolicyConfig CLSID / IID（Windows 7 / 10 / 11 通用稳定接口）
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

/// 枚举当前所有活动的音频输出设备并标注默认设备。
pub fn list_output_devices() -> Vec<AudioDevice> {
    let mut out = Vec::new();
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res: windows::core::Result<()> = (|| {
            let en: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let def_id = en
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .or_else(|_| en.GetDefaultAudioEndpoint(eRender, eConsole))
                .ok()
                .and_then(|d| d.GetId().ok())
                .map(|p| {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0.cast()));
                    s
                })
                .unwrap_or_default();
            let col = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let count = col.GetCount()?;
            for i in 0..count {
                let Ok(dev) = col.Item(i) else { continue };
                let Ok(id_pw) = dev.GetId() else { continue };
                let id = id_pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id_pw.0.cast()));
                let name = dev
                    .OpenPropertyStore(STGM_READ)
                    .ok()
                    .and_then(|st| st.GetValue(&PKEY_DEVICE_FRIENDLY_NAME).ok())
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| id.clone());
                out.push(AudioDevice {
                    is_default: id.eq_ignore_ascii_case(&def_id),
                    id,
                    name,
                });
            }
            Ok(())
        })();
        let _ = res;
        if init {
            CoUninitialize();
        }
    }
    out
}

/// 通过 `IPolicyConfig::SetDefaultEndpoint` 切换系统默认播放设备（同时更新 Console 与 Multimedia 角色）。
pub fn set_default_output(device_id: &str) -> bool {
    if device_id.is_empty() {
        return false;
    }
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let ok = (|| -> bool {
            let Ok(unk): windows::core::Result<IUnknown> =
                CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL)
            else {
                return false;
            };
            let mut raw: *mut c_void = std::ptr::null_mut();
            if unk.query(&IID_POLICY_CONFIG, &mut raw).is_err() || raw.is_null() {
                return false;
            }
            // IPolicyConfig vtable: IUnknown(0..2) + 10 methods -> SetDefaultEndpoint 在槽位 13
            #[repr(C)]
            struct PolicyVtbl {
                methods: [*const c_void; 14],
            }
            #[repr(C)]
            struct PolicyObj {
                vtbl: *const PolicyVtbl,
            }
            type SetDefaultFn = unsafe extern "system" fn(*mut c_void, PCWSTR, u32) -> HRESULT;
            let vtbl = (*raw.cast::<PolicyObj>()).vtbl;
            let set_fn: SetDefaultFn = std::mem::transmute((*vtbl).methods[13]);
            let id_w = HSTRING::from(device_id);
            let r1 = set_fn(raw, PCWSTR(id_w.as_ptr()), eConsole.0 as u32).is_ok();
            let r2 = set_fn(raw, PCWSTR(id_w.as_ptr()), eMultimedia.0 as u32).is_ok();
            let r3 = set_fn(raw, PCWSTR(id_w.as_ptr()), eCommunications.0 as u32).is_ok();
            // Release
            type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
            let rel: ReleaseFn = std::mem::transmute((*vtbl).methods[2]);
            rel(raw);
            r1 || r2 || r3
        })();
        if init {
            CoUninitialize();
        }
        ok
    }
}

/// 读取默认麦克风是否处于静音状态（若无麦克风设备返回 None）。
pub fn mic_muted() -> Option<bool> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = (|| -> Option<bool> {
            let en: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let dev = en.GetDefaultAudioEndpoint(eCapture, eConsole).ok()?;
            let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).ok()?;
            Some(vol.GetMute().ok()?.as_bool())
        })();
        if init {
            CoUninitialize();
        }
        res
    }
}

/// 同步对默认控制台（eConsole）与默认通信（eCommunications）麦克风端点执行静音设置（按 ID 去重）。
pub fn set_mic_muted(muted: bool) -> Option<bool> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let res = (|| -> Option<bool> {
            let en: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let mut applied = false;
            let mut first_id = String::new();
            for role in [eConsole, eCommunications] {
                let Ok(dev) = en.GetDefaultAudioEndpoint(eCapture, role) else {
                    continue;
                };
                let id = dev
                    .GetId()
                    .ok()
                    .map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0.cast()));
                        s
                    })
                    .unwrap_or_default();
                if !first_id.is_empty() && id.eq_ignore_ascii_case(&first_id) {
                    continue;
                }
                if first_id.is_empty() {
                    first_id = id;
                }
                if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                    && vol.SetMute(muted, std::ptr::null()).is_ok()
                {
                    applied = true;
                }
            }
            applied.then_some(muted)
        })();
        if init {
            CoUninitialize();
        }
        res
    }
}

/// 单次 COM 会话原子切换默认控制台与通信麦克风静音状态（防并发连按竞态）。
pub fn toggle_mic_muted() -> Option<bool> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return None;
    }
    let res = unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let out = (|| -> Option<bool> {
            let en: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let primary = en
                .GetDefaultAudioEndpoint(eCapture, eConsole)
                .or_else(|_| en.GetDefaultAudioEndpoint(eCapture, eCommunications))
                .ok()?;
            let pvol: IAudioEndpointVolume = primary.Activate(CLSCTX_ALL, None).ok()?;
            let next = !pvol.GetMute().ok()?.as_bool();
            let mut applied = false;
            let mut first_id = String::new();
            for role in [eConsole, eCommunications] {
                let Ok(dev) = en.GetDefaultAudioEndpoint(eCapture, role) else {
                    continue;
                };
                let id = dev
                    .GetId()
                    .ok()
                    .map(|p| {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0.cast()));
                        s
                    })
                    .unwrap_or_default();
                if !first_id.is_empty() && id.eq_ignore_ascii_case(&first_id) {
                    continue;
                }
                if first_id.is_empty() {
                    first_id = id;
                }
                if let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                    && vol.SetMute(next, std::ptr::null()).is_ok()
                {
                    applied = true;
                }
            }
            applied.then_some(next)
        })();
        if init {
            CoUninitialize();
        }
        out
    };
    BUSY.store(false, Ordering::Release);
    res
}

/// 原生读取已连接经典蓝牙（BTHENUM）与低功耗蓝牙（BTHLEDevice）外设电池电量。
pub fn bluetooth_batteries() -> Vec<BluetoothBattery> {
    const DEVPKEY_BT_BATTERY: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
        pid: 2,
    };
    const DEVPKEY_NAME: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac),
        pid: 10,
    };
    let mut out = Vec::new();
    for enumerator in ["BTHENUM", "BTHLEDevice"] {
        unsafe {
            let Ok(info) = SetupDiGetClassDevsW(
                None,
                PCWSTR(HSTRING::from(enumerator).as_ptr()),
                None,
                DIGCF_ALLCLASSES | DIGCF_PRESENT,
            ) else {
                continue;
            };
            let mut idx = 0u32;
            loop {
                let mut dev = SP_DEVINFO_DATA {
                    cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInfo(info, idx, &mut dev).is_err() {
                    break;
                }
                idx += 1;
                let mut prop_type = DEVPROPTYPE::default();
                let mut level = [0u8; 4];
                let mut req = 0u32;
                if SetupDiGetDevicePropertyW(
                    info,
                    &dev,
                    &DEVPKEY_BT_BATTERY,
                    &mut prop_type,
                    Some(&mut level),
                    Some(&mut req),
                    0,
                )
                .is_ok()
                    && prop_type == DEVPROP_TYPE_BYTE
                    && level[0] <= 100
                {
                    let mut name_buf = [0u8; 512];
                    let mut nt = DEVPROPTYPE::default();
                    let mut nreq = 0u32;
                    let name = if SetupDiGetDevicePropertyW(
                        info,
                        &dev,
                        &DEVPKEY_NAME,
                        &mut nt,
                        Some(&mut name_buf),
                        Some(&mut nreq),
                        0,
                    )
                    .is_ok()
                        && nreq >= 2
                    {
                        let len = (nreq as usize).min(name_buf.len());
                        let units: Vec<u16> = name_buf[..len]
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .take_while(|&u| u != 0)
                            .collect();
                        String::from_utf16_lossy(&units)
                    } else {
                        "蓝牙设备".to_owned()
                    };
                    if !out.iter().any(|b: &BluetoothBattery| b.name == name) {
                        out.push(BluetoothBattery {
                            name,
                            percent: level[0],
                        });
                    }
                }
            }
            let _ = SetupDiDestroyDeviceInfoList(info);
        }
    }
    out
}
