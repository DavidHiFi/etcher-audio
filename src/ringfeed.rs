//! Writes sound straight into "Etcher Virtual Input N" through the driver's
//! control device (`\\.\EtcherVAD`), so no playing device ("Etcher Feed N")
//! has to show in Windows Sound.
//!
//! Keep the codes and layouts in step with `driver\src\etcherctl.h`.

use std::cell::RefCell;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;

const PATH: &str = r"\\.\EtcherVAD";
const VERSION: u32 = 1;
const MAGIC: u32 = 0x4853_5550; // 'PUSH'
const MAX_FRAMES: usize = 4800;
/// The driver's ring runs at the mix rate, float stereo.
pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
/// Most we keep waiting in the ring while an app is reading (80 ms).
const MOST_QUEUED: usize = 3840;
/// Where the fill level is steered to while an app is reading (30 ms).
pub const TARGET_QUEUED: usize = 1440;

// CTL_CODE(FILE_DEVICE_UNKNOWN, 0xE70.., METHOD_BUFFERED, FILE_ANY_ACCESS)
const fn ctl(func: u32) -> u32 {
    (0x22 << 16) | (func << 2)
}
const IOCTL_PUSH: u32 = ctl(0xE70);
const IOCTL_STATUS: u32 = ctl(0xE71);
const IOCTL_STOP: u32 = ctl(0xE72);

const HEADER: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
pub struct Status {
    pub queued: u32,
    pub reading: bool,
}

/// One open line into one input's ring. Input N is ring N - 1.
pub struct RingFeed {
    h: isize,
    index: u32,
    buf: RefCell<Vec<u8>>,
}

fn header(buf: &mut Vec<u8>, index: u32, frames: u32) {
    buf.clear();
    for v in [MAGIC, index, frames, 0] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

impl RingFeed {
    /// Open the line for "Etcher Virtual Input `n`" (1-based).
    pub fn open(n: u8) -> Result<RingFeed, String> {
        if n == 0 || n > 32 {
            return Err(format!("No Etcher input {n}"));
        }
        let w: Vec<u16> = PATH.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| "The Etcher driver is too old or not installed. Reinstall Etcher's devices.".to_string())?;
        let feed = RingFeed { h: h.0 as isize, index: (n - 1) as u32, buf: RefCell::new(Vec::with_capacity(HEADER + MAX_FRAMES * 8)) };
        let (version, _) = feed.call(IOCTL_STATUS, 0, &[])?;
        if version != VERSION {
            return Err(format!("The Etcher driver speaks version {version}, Etcher needs {VERSION}. Reinstall Etcher's devices."));
        }
        Ok(feed)
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.h as *mut core::ffi::c_void)
    }

    /// Send one request; returns (version, status).
    fn call(&self, code: u32, frames: u32, data: &[f32]) -> Result<(u32, Status), String> {
        let mut buf = self.buf.borrow_mut();
        header(&mut buf, self.index, frames);
        for s in data {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        let mut out = [0u32; 4];
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(
                self.handle(),
                code,
                Some(buf.as_ptr().cast()),
                buf.len() as u32,
                Some(out.as_mut_ptr().cast()),
                16,
                Some(&mut got),
                None,
            )
        }
        .map_err(|e| format!("Etcher input {}: {e}", self.index + 1))?;
        if got < 16 || out[0] != MAGIC {
            return Ok((0, Status::default()));
        }
        Ok((out[1], Status { queued: out[2], reading: out[3] != 0 }))
    }

    pub fn status(&self) -> Result<Status, String> {
        self.call(IOCTL_STATUS, 0, &[]).map(|(_, s)| s)
    }

    /// Frames waiting for the app that reads this input. An error while no app
    /// is reading, so the mix keeps its own time instead of following an empty ring.
    pub fn queued(&self) -> Result<u32, String> {
        let s = self.status()?;
        if s.reading {
            Ok(s.queued)
        } else {
            Err("No app is reading".into())
        }
    }

    /// Write interleaved stereo. Returns the frames taken: all of them while
    /// nobody reads, else only what fits under the cap.
    pub fn write(&self, data: &[f32]) -> Result<usize, String> {
        let frames = data.len() / 2;
        if frames == 0 {
            return Ok(0);
        }
        let s = self.status()?;
        let room = if s.reading { MOST_QUEUED.saturating_sub(s.queued as usize) } else { frames };
        let take = frames.min(room);
        for chunk in data[..take * 2].chunks(MAX_FRAMES * 2) {
            self.call(IOCTL_PUSH, (chunk.len() / 2) as u32, chunk)?;
        }
        Ok(take)
    }

    pub fn stop(&self) {
        let _ = self.call(IOCTL_STOP, 0, &[]);
    }
}

impl Drop for RingFeed {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_match_the_driver() {
        assert_eq!(IOCTL_PUSH, 0x0022_39C0);
        assert_eq!(IOCTL_STATUS, 0x0022_39C4);
        assert_eq!(IOCTL_STOP, 0x0022_39C8);
    }

    #[test]
    fn header_layout() {
        let mut b = Vec::new();
        header(&mut b, 3, 480);
        assert_eq!(b.len(), HEADER);
        assert_eq!(&b[..4], b"PUSH");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), 480);
    }
}
