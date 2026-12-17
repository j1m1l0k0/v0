//! Device association: which user an input device belongs to.
//!
//! The GDK documents that a successful `XUserAddAsync` pairs the system's
//! input devices with the user, and titles look the user up by device
//! (`XUserFindForDevice`, `XUserRegisterForDeviceAssociationChanged`). The
//! runtime serves one user, so every device - including the null device a
//! title passes for "the default user" - belongs to it. The association is
//! never changed back, so no change event is ever queued.

use std::ffi::c_void;

/// Whether `device` is associated with the one user. Always true: there is
/// exactly one user and no other one a device could belong to.
pub fn associated(device: *const c_void) -> bool {
    let _ = device;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_device_belongs_to_the_one_user() {
        assert!(associated(std::ptr::null()));
        assert!(associated(1_usize as *const c_void));
    }
}
