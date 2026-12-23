//! Virtual USB sound cards, served over USB/IP on this machine only. The signed usbip-win2 driver attaches them
//! and Windows runs them with its own USB audio driver.

mod clock;
mod device;
mod server;
pub mod uac2;

pub use clock::{Clock, SteeredClock};
pub use server::Server;
