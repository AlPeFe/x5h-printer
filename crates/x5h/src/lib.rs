//! # x5h
//!
//! Driver for the X5h-family Bluetooth thermal mini printers (the ones the
//! "Tiny Print" app drives), plus raster/text preparation.
//!
//! ```no_run
//! use x5h::{Bitmap, Dither, Printer, Profile, TextOptions, render_text};
//!
//! let bm = Bitmap::from_image_bytes(&std::fs::read("foto.png").unwrap(), 384, Dither::FloydSteinberg, false).unwrap();
//! let mut printer = Printer::connect_auto("00:00:00:04:5A:EA", Profile::D1).unwrap();
//! printer.print_bitmap(&bm).unwrap();
//! ```
//!
//! ```no_run
//! use x5h::{render_text, Printer, Profile, TextOptions};
//! let bm = render_text("hola", 384, &TextOptions::default());
//! let mut printer = Printer::connect_auto("00:00:00:04:5A:EA", Profile::D1).unwrap();
//! printer.print_bitmap(&bm).unwrap();
//! ```
//!
//! Transport is classic RFCOMM/SPP (the X5h exposes the Serial Port profile).
//! BLE-only variants of the family are not supported yet.

pub mod bitmap;
pub mod device;
pub mod error;
pub mod profile;
pub mod protocol;
pub mod text;
pub mod transport;

pub use bitmap::{Bitmap, Dither};
pub use device::{hex, pair, scan, Discovered, Printer};
pub use error::{Error, Result};
pub use profile::Profile;
pub use protocol::{build_job, frame, JobOptions, Reply};
pub use text::{render_text, TextOptions};
