//! Our devices as Windows' sound settings know them. Nothing here changes a device that is not ours.

// Windows' own names
#![allow(non_snake_case)]

use crate::win::{text, wide};
use std::ffi::c_void;
use windows::core::{interface, IUnknown, IUnknown_Vtbl, Interface, Result, BSTR, GUID, HRESULT, PCWSTR, PROPVARIANT};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_IDW, CM_Get_Parent, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows::Win32::Devices::FunctionDiscovery::{PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eAll, eCapture, eRender, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator, IMMEndpoint, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree, CLSCTX_ALL, STGM_READ, STGM_READWRITE};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

/// What shows in brackets after the name of each of our devices.
pub const MAKER: &str = "Etcher";

/// The interface Windows' own sound settings use. The unused slots keep the table in order.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    unsafe fn GetMixFormat(&self, id: PCWSTR, format: *mut *mut c_void) -> HRESULT;
    unsafe fn GetDeviceFormat(&self, id: PCWSTR, default: i32, format: *mut *mut c_void) -> HRESULT;
    unsafe fn ResetDeviceFormat(&self, id: PCWSTR) -> HRESULT;
    unsafe fn SetDeviceFormat(&self, id: PCWSTR, a: *mut c_void, b: *mut c_void) -> HRESULT;
    unsafe fn GetProcessingPeriod(&self, id: PCWSTR, default: i32, a: *mut i64, b: *mut i64) -> HRESULT;
    unsafe fn SetProcessingPeriod(&self, id: PCWSTR, a: *mut i64) -> HRESULT;
    unsafe fn GetShareMode(&self, id: PCWSTR, mode: *mut c_void) -> HRESULT;
    unsafe fn SetShareMode(&self, id: PCWSTR, mode: *mut c_void) -> HRESULT;
    unsafe fn GetPropertyValue(&self, id: PCWSTR, effects: i32, key: *const PROPERTYKEY, value: *mut Variant) -> HRESULT;
    unsafe fn SetPropertyValue(&self, id: PCWSTR, effects: i32, key: *const PROPERTYKEY, value: *const Variant) -> HRESULT;
    unsafe fn SetDefaultEndpoint(&self, id: PCWSTR, role: i32) -> HRESULT;
}

const POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
/// PKEY_AudioEndpoint_Disable_SysFx, kept with the device's effect settings.
const DISABLE_EFFECTS: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 5 };
const VT_UI4: u16 = 19;
const VT_LPWSTR: u16 = 31;

/// A PROPVARIANT holding a number.
#[repr(C)]
#[derive(Default)]
struct Variant {
    vt: u16,
    reserved: [u16; 3],
    value: u64,
    more: u64,
}

pub fn enumerator() -> Result<IMMDeviceEnumerator> {
    crate::win::init_com();
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn policy() -> Result<IPolicyConfig> {
    unsafe { CoCreateInstance(&POLICY_CONFIG, None, CLSCTX_ALL) }
}

pub fn endpoint_id(device: &IMMDevice) -> Result<String> {
    unsafe {
        let id = device.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(text)
    }
}

/// One of our devices, found by its USB id and serial.
pub struct Endpoint {
    pub id: String,
    pub serial: String,
    pub vendor: u16,
    pub product: u16,
    pub name: String,
    pub maker: String,
    device: IMMDevice,
}

/// Every one of our devices Windows can use right now.
pub fn ours() -> Result<Vec<Endpoint>> {
    let mut found = vec![];
    unsafe {
        let all = enumerator()?.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE)?;
        for n in 0..all.GetCount()? {
            let Ok(device) = all.Item(n) else { continue };
            let Ok(id) = endpoint_id(&device) else { continue };
            let Some((vendor, product, serial)) = usb_identity(&id) else { continue };
            found.push(Endpoint {
                serial,
                vendor,
                product,
                name: property(&device, &PKEY_Device_DeviceDesc),
                maker: property(&device, &PKEY_DeviceInterface_FriendlyName),
                device,
                id,
            });
        }
    }
    Ok(found)
}

/// The USB id and serial behind an endpoint, if it is one of ours. Names prove nothing; the device tree does.
fn usb_identity(endpoint: &str) -> Option<(u16, u16, String)> {
    let path = wide(&format!("SWD\\MMDEVAPI\\{endpoint}"));
    unsafe {
        let mut node = 0;
        if CM_Locate_DevNodeW(&mut node, PCWSTR(path.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return None;
        }
        // the endpoint hangs off the audio interface, and that off the USB device
        for _ in 0..3 {
            let mut parent = 0;
            let mut buffer = [0; 260];
            if CM_Get_Parent(&mut parent, node, 0) != CR_SUCCESS || CM_Get_Device_IDW(parent, &mut buffer, 0) != CR_SUCCESS {
                return None;
            }
            if let Some(identity) = parse_instance(&text(&buffer)) {
                return Some(identity);
            }
            node = parent;
        }
    }
    None
}

fn parse_instance(instance: &str) -> Option<(u16, u16, String)> {
    let mut parts = instance.split('\\');
    let (bus, id, serial) = (parts.next()?, parts.next()?.to_ascii_uppercase(), parts.next()?.to_ascii_uppercase());
    let (vendor, product) = id.strip_prefix("VID_")?.split_once("&PID_")?;
    if !bus.eq_ignore_ascii_case("USB") || parts.next().is_some() || !crate::driver::is_serial(&serial) {
        return None;
    }
    Some((u16::from_str_radix(vendor, 16).ok()?, u16::from_str_radix(product, 16).ok()?, serial))
}

unsafe fn property(device: &IMMDevice, key: &PROPERTYKEY) -> String {
    let value = device.OpenPropertyStore(STGM_READ).and_then(|store| store.GetValue(key));
    value.ok().and_then(|v| BSTR::try_from(&v).ok()).map(|b| b.to_string()).unwrap_or_default()
}

/// A text PROPVARIANT. It frees its copy of the text itself.
unsafe fn text_variant(s: &str) -> PROPVARIANT {
    use windows_core::imp::{PROPVARIANT as Raw, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
    let wide = wide(s);
    let copy = CoTaskMemAlloc(wide.len() * 2) as *mut u16;
    std::ptr::copy_nonoverlapping(wide.as_ptr(), copy, wide.len());
    PROPVARIANT::from_raw(Raw {
        Anonymous: PROPVARIANT_0 {
            Anonymous: PROPVARIANT_0_0 {
                vt: VT_LPWSTR,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { pwszVal: copy },
            },
        },
    })
}

impl Endpoint {
    pub fn rename(&self, name: &str) -> Result<()> {
        self.set_text(&PKEY_Device_DeviceDesc, name)
    }

    /// Windows numbers devices of the same make ("2- Etcher"); this takes the number away.
    pub fn set_maker(&self) -> Result<()> {
        self.set_text(&PKEY_DeviceInterface_FriendlyName, MAKER)
    }

    fn set_text(&self, key: &PROPERTYKEY, value: &str) -> Result<()> {
        unsafe {
            let store = self.device.OpenPropertyStore(STGM_READWRITE)?;
            store.SetValue(key, &text_variant(value))?;
            store.Commit()
        }
    }

    /// Turns off Windows' own sound effects, which would change what the mixer hears.
    pub fn effects_off(&self) -> Result<()> {
        let id = wide(&self.id);
        let on = Variant { vt: VT_UI4, value: 1, ..Default::default() };
        unsafe { policy()?.SetPropertyValue(PCWSTR(id.as_ptr()), 1, &DISABLE_EFFECTS, &on).ok() }
    }

    pub fn effects_are_off(&self) -> bool {
        let id = wide(&self.id);
        let mut value = Variant::default();
        let read = policy().and_then(|p| unsafe {
            p.GetPropertyValue(PCWSTR(id.as_ptr()), 1, &DISABLE_EFFECTS, &mut value).ok()
        });
        read.is_ok() && value.vt == VT_UI4 && value.value as u32 == 1
    }

    /// Neither louder nor quieter. "100 %" would not do: on recording devices that is 30 dB louder.
    pub fn full_volume(&self) -> Result<()> {
        unsafe {
            let volume: IAudioEndpointVolume = self.device.Activate(CLSCTX_ALL, None)?;
            volume.SetMasterVolumeLevel(0.0, std::ptr::null())?;
            volume.SetMute(false, std::ptr::null())
        }
    }
}

/// Windows' default devices, for each direction and role.
#[derive(Clone, Debug, PartialEq)]
pub struct Defaults(Vec<(EDataFlow, ERole, String)>);

impl Defaults {
    pub fn now() -> Result<Defaults> {
        let all = enumerator()?;
        let mut defaults = vec![];
        for flow in [eRender, eCapture] {
            for role in (0..3).map(ERole) {
                // there may be none
                if let Ok(id) = unsafe { all.GetDefaultAudioEndpoint(flow, role) }.and_then(|d| endpoint_id(&d)) {
                    defaults.push((flow, role, id));
                }
            }
        }
        Ok(Defaults(defaults))
    }

    /// Puts back every default Windows moved to one of `new`. A choice made by anyone else stands.
    pub fn restore_from(&self, new: &[String]) -> Result<usize> {
        let mut restored = 0;
        for (flow, role, id) in Defaults::now()?.0 {
            let before = self.0.iter().find(|b| (b.0, b.1) == (flow, role));
            if let Some((_, _, before)) = before.filter(|b| b.2 != id && new.contains(&id)) {
                let before = wide(before);
                unsafe { policy()?.SetDefaultEndpoint(PCWSTR(before.as_ptr()), role.0).ok()? };
                restored += 1;
            }
        }
        Ok(restored)
    }
}

pub fn flow(device: &IMMDevice) -> Result<EDataFlow> {
    unsafe { device.cast::<IMMEndpoint>()?.GetDataFlow() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_usb_devices_are_recognised() {
        let ours = parse_instance("USB\\VID_1209&PID_0001\\ETB1538BD7FF4DFD13").unwrap();
        assert_eq!(ours, (0x1209, 1, "ETB1538BD7FF4DFD13".into()));
        for other in [
            "USB\\VID_1209&PID_0001&MI_00\\6&2F3B&0&0000",
            "USB\\VID_1209&PID_0001\\SOMEONEELSE",
            "USB\\ROOT_HUB30\\5&1234&0&0",
            "ROOT\\MEDIA\\0000",
            "HDAUDIO\\FUNC_01&VEN_10EC\\ETB1538BD7FF4DFD13",
        ] {
            assert!(parse_instance(other).is_none(), "{other}");
        }
    }
}
