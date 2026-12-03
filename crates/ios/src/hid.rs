//! HID report timestamps and the virtual keyboard's report (decision D757).

use std::time::Duration;

/// The keyboard report's ID, 232 usage bits, one constant byte, the 48-bit timestamp and two vendor bytes, as the
/// descriptor idevice registers for the virtual keyboard lays them out.
const KEYBOARD_REPORT_ID: u8 = 0x01;
const KEYBOARD_REPORT: usize = 39;
const TIMESTAMP_AT: usize = 31;

/// The time of a HID report `since` an origin, in the device's mach ticks of 24 MHz, cut to the 48 bits a report
/// holds. Reports stamped in nanoseconds made every interval look 41.7 times longer, and a 12 ms key press opened the
/// press-and-hold accent menu (DIYgod/pinky, `docs/notes/ios.md`, iPhone 13 mini, iOS 27).
pub fn ticks(since: Duration) -> u64 {
    ((since.as_nanos() * 3 / 125) as u64) & ((1 << 48) - 1)
}

/// The report that replaces the virtual keyboard's pressed keys with `usages`, stamped `ticks`.
pub fn keyboard_report(usages: &[u16], ticks: u64) -> Vec<u8> {
    let mut report = vec![0; KEYBOARD_REPORT];
    report[0] = KEYBOARD_REPORT_ID;
    for &usage in usages {
        report[1 + usize::from(usage / 8)] |= 1 << (usage % 8);
    }
    report[TIMESTAMP_AT..TIMESTAMP_AT + 6].copy_from_slice(&ticks.to_le_bytes()[..6]);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_is_24_million_ticks() {
        assert_eq!(ticks(Duration::from_secs(1)), 24_000_000);
        assert_eq!(ticks(Duration::from_millis(12)), 288_000);
        assert_eq!(ticks(Duration::ZERO), 0);
    }

    #[test]
    fn ticks_stay_in_the_48_bits_a_report_holds() {
        let long = Duration::from_secs(200 * 24 * 3600);
        assert!(ticks(long) < 1 << 48);
    }

    #[test]
    fn a_keyboard_report_holds_the_pressed_usages_and_its_time() {
        let report = keyboard_report(&[0xE1, 0x04], 288_000);
        assert_eq!(report.len(), 39);
        assert_eq!(report[0], 0x01);
        assert_eq!(report[1], 1 << 4, "usage 4 is bit 4 of the first byte");
        assert_eq!(report[29], 1 << 1, "usage 225 is bit 1 of the 29th byte");
        assert_eq!(report[1..30].iter().map(|b| b.count_ones()).sum::<u32>(), 2);
        assert_eq!(report[30], 0);
        assert_eq!(&report[31..37], &288_000u64.to_le_bytes()[..6]);
        assert_eq!(&report[37..], &[0, 0]);
    }

    #[test]
    fn a_report_with_nothing_pressed_releases_every_key() {
        assert!(keyboard_report(&[], 0)[1..].iter().all(|&b| b == 0));
    }
}
