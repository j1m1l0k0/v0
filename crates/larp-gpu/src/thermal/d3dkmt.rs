//! The card's temperature from Windows' adapter performance data: the same
//! query the Task Manager makes, through the display driver, so it reads
//! alike whatever the card's vendor. What the driver does not report comes
//! back zero and is left out.

use windows_sys::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTER_PERFDATACAPS, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID,
    D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
    KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_ADAPTERPERFDATA_CAPS,
};
use windows_sys::Win32::Foundation::LUID;

use super::provider::Reading;

pub(super) struct D3dkmt {
    /// The display driver's adapter handle; zero when closed.
    adapter: u32,
    /// What the driver says its sensors are worth, where it says.
    caps: Option<D3DKMT_ADAPTER_PERFDATACAPS>,
}

impl D3dkmt {
    pub(super) fn new() -> Self {
        Self { adapter: 0, caps: None }
    }

    /// Opens the adapter the D3D12 device runs on, once.
    fn open(&mut self) -> Option<()> {
        if self.adapter != 0 {
            return Some(());
        }
        let host = crate::host::host()?;
        // SAFETY: the device is live, and the call only reads it.
        let luid = unsafe { host.device.GetAdapterLuid() };
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: LUID { LowPart: luid.LowPart, HighPart: luid.HighPart },
            hAdapter: 0,
        };
        // SAFETY: `open` is a live structure of the size the call expects.
        let status = unsafe { D3DKMTOpenAdapterFromLuid(&mut open) };
        if status < 0 || open.hAdapter == 0 {
            return None;
        }
        self.adapter = open.hAdapter;
        self.caps = self.query(KMTQAITYPE_ADAPTERPERFDATA_CAPS);
        Some(())
    }

    fn close(&mut self) {
        if self.adapter == 0 {
            return;
        }
        let close = D3DKMT_CLOSEADAPTER { hAdapter: self.adapter };
        // SAFETY: the handle was opened above and is closed once.
        unsafe { D3DKMTCloseAdapter(&close) };
        self.adapter = 0;
        self.caps = None;
    }

    /// One query of the adapter's data; `T` is the structure its type fills.
    fn query<T: Default>(&self, kind: i32) -> Option<T> {
        let mut data = T::default();
        let mut info = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.adapter,
            Type: kind,
            pPrivateDriverData: std::ptr::from_mut(&mut data).cast(),
            PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
        };
        // SAFETY: `info` names `data`, a live structure of the size given.
        let status = unsafe { D3DKMTQueryAdapterInfo(&mut info) };
        (status >= 0).then_some(data)
    }

    pub(super) fn read(&mut self) -> Option<Reading> {
        self.open()?;
        let Some(data) = self.query::<D3DKMT_ADAPTER_PERFDATA>(KMTQAITYPE_ADAPTERPERFDATA) else {
            // The handle may have outlived a device reset: reopen next time.
            self.close();
            return None;
        };
        let celsius = tenths(data.Temperature)?;
        let (max_celsius, warning_celsius) = match self.caps {
            Some(caps) => (tenths(caps.TemperatureMax), tenths(caps.TemperatureWarning)),
            None => (None, None),
        };
        Some(Reading {
            celsius,
            fan_rpm: (data.FanRPM > 0).then_some(data.FanRPM),
            max_celsius,
            warning_celsius,
            ..Reading::default()
        })
    }
}

impl Drop for D3dkmt {
    fn drop(&mut self) {
        self.close();
    }
}

/// A temperature the adapter data gives in tenths of a degree Celsius, if
/// it is plausible: a driver with no such sensor reports zero.
fn tenths(value: u32) -> Option<f32> {
    let celsius = value as f32 / 10.0;
    (1.0..=150.0).contains(&celsius).then_some(celsius)
}

#[cfg(test)]
mod tests {
    use super::tenths;

    #[test]
    fn adapter_temperatures_are_tenths_of_celsius_and_zero_is_no_sensor() {
        assert_eq!(tenths(620), Some(62.0));
        assert_eq!(tenths(0), None);
        assert_eq!(tenths(2000), None);
    }
}
