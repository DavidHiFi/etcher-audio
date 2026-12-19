//! Loading a plugin's file and asking its factory what it holds.
//!
//! A loaded module is never unloaded: many plugins crash when their DLL goes
//! away while a thread or window of theirs is still alive.

use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use vst3::Steinberg::*;
use vst3::{ComPtr, Interface};

use super::uid_string;

pub struct Module {
    pub path: PathBuf,
    pub factory: ComPtr<IPluginFactory>,
}

unsafe impl Send for Module {}
unsafe impl Sync for Module {}

/// One class a plugin file offers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ClassInfo {
    pub uid: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    /// "Audio Module Class" for anything that processes sound.
    pub category: String,
    /// Steinberg's sub categories, e.g. "Fx|EQ".
    #[serde(default)]
    pub sub: String,
    #[serde(default)]
    pub version: String,
}

fn text(b: &[i8]) -> String {
    let bytes: Vec<u8> = b.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// The binary inside a plugin: the file itself, or the 64-bit file in a bundle.
pub fn binary_of(p: &Path) -> Option<PathBuf> {
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    let stem = p.file_name()?.to_string_lossy().to_string();
    let inner = p.join("Contents").join("x86_64-win").join(&stem);
    if inner.is_file() {
        return Some(inner);
    }
    // Some bundles name the inner file differently; take the one .vst3 inside.
    let dir = p.join("Contents").join("x86_64-win");
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|f| f.is_file() && f.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3")))
}

/// The bundle folder a binary lives in, for plugins that load files beside it.
pub fn bundle_of(bin: &Path) -> Option<PathBuf> {
    let arch = bin.parent()?;
    let contents = arch.parent()?;
    if contents.file_name()?.eq_ignore_ascii_case("Contents") {
        contents.parent().map(Path::to_path_buf)
    } else {
        None
    }
}

/// What identifies one version of a plugin binary: where it is, when it
/// changed (whole seconds) and how big it is. A replaced or updated file
/// gets a new key instead of silently reusing the old module.
pub type CacheKey = (PathBuf, u64, u64);

pub fn cache_key(bin: &Path) -> CacheKey {
    let (mtime, len) = match std::fs::metadata(bin) {
        Ok(m) => {
            let mt = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            (mt, m.len())
        }
        Err(_) => (0, 0),
    };
    (bin.to_path_buf(), mtime, len)
}

static LOADED: OnceLock<Mutex<HashMap<CacheKey, Arc<Module>>>> = OnceLock::new();
/// Binaries whose start-up (`InitDll` / factory) refused, with the reason,
/// keyed like `LOADED`: a retry does not pay for the same refusal again,
/// and a replaced file is tried afresh.
static FAILED: OnceLock<Mutex<HashMap<CacheKey, String>>> = OnceLock::new();

/// Load (once per version of the file) and return its module.
pub fn load(path: &Path) -> Result<Arc<Module>, String> {
    let bin = binary_of(path).ok_or_else(|| format!("{} has no 64-bit Windows plugin inside", path.display()))?;
    let key = cache_key(&bin);
    let map = LOADED.get_or_init(Default::default);
    if let Some(m) = map.lock().unwrap().get(&key) {
        return Ok(Arc::clone(m));
    }
    let failed = FAILED.get_or_init(Default::default);
    if let Some(e) = failed.lock().unwrap().get(&key) {
        return Err(e.clone());
    }
    let m = match unsafe { open(&bin) } {
        Ok(m) => Arc::new(m),
        Err(e) => {
            failed.lock().unwrap().insert(key, e.clone());
            return Err(e);
        }
    };
    map.lock().unwrap().insert(key, Arc::clone(&m));
    Ok(m)
}

unsafe fn open(bin: &Path) -> Result<Module, String> {
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::System::LibraryLoader::*;
    let wide: Vec<u16> = bin.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
    // Let the plugin find DLLs that sit beside it.
    let h = LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
        .map_err(|e| format!("cannot load {}: {e}", bin.display()))?;
    type InitDll = unsafe extern "system" fn() -> bool;
    type GetFactory = unsafe extern "system" fn() -> *mut IPluginFactory;
    if let Some(init) = GetProcAddress(h, PCSTR(b"InitDll\0".as_ptr())) {
        let init: InitDll = std::mem::transmute(init);
        if !init() {
            return Err(format!("{} refused to start (InitDll)", bin.display()));
        }
    }
    let get = GetProcAddress(h, PCSTR(b"GetPluginFactory\0".as_ptr()))
        .ok_or_else(|| format!("{} is not a VST3 plugin (no GetPluginFactory)", bin.display()))?;
    let get: GetFactory = std::mem::transmute(get);
    let raw = get();
    // `GetPluginFactory` hands back a borrowed pointer (the module owns the
    // factory). Wrapping it in an owning `ComPtr` would release a reference
    // nobody took if this `Module` were ever dropped; that cannot happen
    // today because modules sit in the `LOADED` cache forever and loaded
    // libraries are never unloaded. Keep it that way: do not evict cache
    // entries without first leaking this pointer deliberately (F18).
    let factory = ComPtr::from_raw(raw).ok_or_else(|| format!("{} gave no plugin factory", bin.display()))?;
    Ok(Module { path: bin.to_path_buf(), factory })
}

impl Module {
    pub fn vendor(&self) -> String {
        unsafe {
            let mut fi: PFactoryInfo = std::mem::zeroed();
            if self.factory.getFactoryInfo(&mut fi) == kResultOk {
                text(&fi.vendor)
            } else {
                String::new()
            }
        }
    }

    pub fn classes(&self) -> Vec<ClassInfo> {
        let vendor = self.vendor();
        let f2 = self.factory.cast::<IPluginFactory2>();
        let n = unsafe { self.factory.countClasses() };
        let mut out = Vec::new();
        for i in 0..n {
            unsafe {
                if let Some(f2) = &f2 {
                    let mut ci: PClassInfo2 = std::mem::zeroed();
                    if f2.getClassInfo2(i, &mut ci) == kResultOk {
                        let v = text(&ci.vendor);
                        out.push(ClassInfo {
                            uid: uid_string(&ci.cid),
                            name: text(&ci.name),
                            vendor: if v.is_empty() { vendor.clone() } else { v },
                            category: text(&ci.category),
                            sub: text(&ci.subCategories),
                            version: text(&ci.version),
                        });
                        continue;
                    }
                }
                let mut ci: PClassInfo = std::mem::zeroed();
                if self.factory.getClassInfo(i, &mut ci) == kResultOk {
                    out.push(ClassInfo {
                        uid: uid_string(&ci.cid),
                        name: text(&ci.name),
                        vendor: vendor.clone(),
                        category: text(&ci.category),
                        sub: String::new(),
                        version: String::new(),
                    });
                }
            }
        }
        out
    }

    /// Make one object of a class, asking for interface `I`.
    pub fn create<I: Interface>(&self, cid: &TUID) -> Option<ComPtr<I>> {
        let mut obj: *mut c_void = std::ptr::null_mut();
        let iid = I::IID;
        let r = unsafe { self.factory.createInstance(cid.as_ptr() as FIDString, iid.as_ptr() as FIDString, &mut obj) };
        if r != kResultOk || obj.is_null() {
            return None;
        }
        unsafe { ComPtr::from_raw(obj as *mut I) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_file_gets_a_new_cache_key() {
        let p = std::env::temp_dir().join(format!("etcher-module-key-{}.vst3", std::process::id()));
        std::fs::write(&p, b"x").unwrap();
        let a = cache_key(&p);
        std::fs::write(&p, b"longer contents").unwrap();
        let b = cache_key(&p);
        let _ = std::fs::remove_file(&p);
        // Same path, different size: a different version of the file.
        assert_eq!(a.0, b.0);
        assert_ne!(a.2, b.2);
        assert_ne!(a, b);
        // A missing file keys as (0, 0) instead of panicking.
        assert_eq!(cache_key(&p).1..cache_key(&p).2, 0..0);
    }
}

pub fn cstr(p: *const i8) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}
