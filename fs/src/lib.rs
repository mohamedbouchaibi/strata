//! Strata's filesystem: the on-disk format, the transaction log, and the
//! operations the fs service offers. no_std and allocation-free so the fs
//! service can run it; host tests run it on memory. Work in progress: the
//! checker, the host tests and docs/fs.md are not written yet.
#![no_std]

mod crc;
pub mod fs;
pub mod layout;

pub use crc::crc32c;
pub use fs::{BlockDevice, DeviceError, Error, Fs, Mem, MountInfo, OpenFlags, Result, Stat, StatFs};
