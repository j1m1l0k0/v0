//! The processors' temperature from the ACPI thermal zones, through PDH:
//! the zones Windows exposes to any monitoring program, in kelvin. Machines
//! without a usable zone simply have no row.

use std::mem::size_of;
use std::ptr;

use windows_sys::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PdhRemoveCounter,
};

use super::provider::Reading;

/// The counter the zones' temperature is read from. The English name keeps
/// it the same on any Windows language.
const ZONES: &str = "\\Thermal Zone Information(*)\\Temperature";

pub(super) struct Pdh {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl Pdh {
    pub(super) fn new() -> Self {
        Self { query: ptr::null_mut(), counter: ptr::null_mut() }
    }

    fn open(&mut self) -> Option<()> {
        if !self.query.is_null() {
            return Some(());
        }
        let mut query = ptr::null_mut();
        // SAFETY: a real-time query needs no data source, and `query` is a
        // live out parameter.
        if unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let path: Vec<u16> = ZONES.encode_utf16().chain([0]).collect();
        let mut counter = ptr::null_mut();
        // SAFETY: `query` was just opened, and the path is nul-terminated.
        if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) } != 0 {
            // SAFETY: closing the query just opened.
            unsafe { PdhCloseQuery(query) };
            return None;
        }
        self.query = query;
        self.counter = counter;
        Some(())
    }

    fn close(&mut self) {
        if self.query.is_null() {
            return;
        }
        // SAFETY: the query is open and the counter belongs to it.
        unsafe {
            PdhRemoveCounter(self.counter);
            PdhCloseQuery(self.query);
        }
        self.query = ptr::null_mut();
        self.counter = ptr::null_mut();
    }

    pub(super) fn read(&mut self) -> Option<Reading> {
        self.open()?;
        // SAFETY: the query is open.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            self.close();
            return None;
        }
        let mut size = 0u32;
        let mut count = 0u32;
        // SAFETY: asking for the buffer's size, with no buffer yet.
        let status =
            unsafe { PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, ptr::null_mut()) };
        if status != PDH_MORE_DATA || size == 0 {
            return None;
        }
        let item = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let capacity = size as usize / item + 1;
        let mut buffer = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); capacity];
        let mut size = (capacity * item) as u32;
        let mut count = 0u32;
        // SAFETY: `buffer` holds at least the size PDH asked for.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, buffer.as_mut_ptr())
        };
        if status != 0 {
            return None;
        }
        let count = (count as usize).min(buffer.len());
        buffer[..count]
            .iter()
            .filter_map(zone_celsius)
            .reduce(f32::max)
            .map(|celsius| Reading { celsius, ..Reading::default() })
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        self.close();
    }
}

/// One zone's reading in degrees Celsius, if it is a plausible temperature.
fn zone_celsius(item: &PDH_FMT_COUNTERVALUE_ITEM_W) -> Option<f32> {
    if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA && item.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA {
        return None;
    }
    // SAFETY: the array was asked for as PDH_FMT_DOUBLE, so the union holds
    // a double.
    let value = unsafe { item.FmtValue.Anonymous.doubleValue };
    // The ACPI counter is in kelvin; a driver that reports Celsius instead
    // is taken as such.
    let celsius = if (250.0..=400.0).contains(&value) { value - 273.15 } else { value };
    (0.0..=125.0).contains(&celsius).then_some(celsius as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Performance::{PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_0};

    fn item(status: u32, value: f64) -> PDH_FMT_COUNTERVALUE_ITEM_W {
        PDH_FMT_COUNTERVALUE_ITEM_W {
            szName: ptr::null_mut(),
            FmtValue: PDH_FMT_COUNTERVALUE { CStatus: status, Anonymous: PDH_FMT_COUNTERVALUE_0 { doubleValue: value } },
        }
    }

    #[test]
    fn zone_temperatures_are_kelvin_and_implausible_ones_are_dropped() {
        let ok = PDH_CSTATUS_VALID_DATA;
        assert!((zone_celsius(&item(ok, 300.0)).unwrap() - 26.85).abs() < 0.01);
        assert_eq!(zone_celsius(&item(ok, 60.0)), Some(60.0));
        assert_eq!(zone_celsius(&item(ok, 2732.0)), None);
        assert_eq!(zone_celsius(&item(0x8000_07d0, 300.0)), None);
    }
}
