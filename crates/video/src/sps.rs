//! A High profile sequence parameter set told to openh264 as profile 66 (decision D840).

use std::borrow::Cow;

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const NAL_SPS: u8 = 7;
const HIGH: u8 = 100;
const BASELINE: u8 = 66;

/// `annex_b`, as the depacketizer writes it, with each High profile SPS that says nothing profile 66 cannot say
/// claiming that profile instead. openh264 2.6 reorders the reference list of a High profile CABAC picture on a path
/// that matches a long-term picture by a number it never sets for one marked long-term by its own header, so the
/// picture is predicted from the wrong one. Streams of every other profile take its other path, which is right.
pub(crate) fn as_baseline(annex_b: &[u8]) -> Cow<'_, [u8]> {
    let starts: Vec<usize> = annex_b
        .windows(START_CODE.len())
        .enumerate()
        .filter(|(_, w)| *w == START_CODE)
        .map(|(at, _)| at + START_CODE.len())
        .collect();
    let mut out = Vec::new();
    let mut copied = 0;
    for (i, &start) in starts.iter().enumerate() {
        let end = starts
            .get(i + 1)
            .map_or(annex_b.len(), |next| next - START_CODE.len());
        let nal = &annex_b[start..end];
        if nal.first().is_none_or(|header| header & 0x1f != NAL_SPS) {
            continue;
        }
        if let Some(claimed) = claim(nal) {
            out.extend_from_slice(&annex_b[copied..start]);
            out.extend_from_slice(&claimed);
            copied = end;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(annex_b);
    }
    out.extend_from_slice(&annex_b[copied..]);
    Cow::Owned(out)
}

fn claim(nal: &[u8]) -> Option<Vec<u8>> {
    let (&header, escaped) = nal.split_first()?;
    let rbsp = unescape(escaped);
    let [HIGH, constraints, level, rest @ ..] = rbsp.as_slice() else {
        return None;
    };
    let bits: Vec<bool> = rest
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1 == 1))
        .collect();
    let mut at = 0;
    exp_golomb(&bits, &mut at)?;
    let id = at;
    let chroma_420 = exp_golomb(&bits, &mut at)? == 1;
    let eight_bit = exp_golomb(&bits, &mut at)? == 0 && exp_golomb(&bits, &mut at)? == 0;
    let no_bypass_or_matrix = bits.get(at..at + 2)? == [false, false];
    if !(chroma_420 && eight_bit && no_bypass_or_matrix) {
        return None;
    }
    let stop = bits.iter().rposition(|&bit| bit)?;
    let kept: Vec<bool> = [&bits[..id], bits.get(at + 2..=stop)?].concat();
    let mut claimed = vec![BASELINE, *constraints, *level];
    claimed.extend(kept.chunks(8).map(|byte| {
        (0..8).fold(0, |value, i| {
            value << 1 | u8::from(byte.get(i).copied().unwrap_or(false))
        })
    }));
    let mut out = vec![header];
    out.extend(escape(&claimed));
    Some(out)
}

fn exp_golomb(bits: &[bool], at: &mut usize) -> Option<u32> {
    let zeros = bits.get(*at..)?.iter().position(|&bit| bit)?;
    if zeros > 31 {
        return None;
    }
    let digits = bits.get(*at + zeros..*at + 2 * zeros + 1)?;
    *at += 2 * zeros + 1;
    let value = digits
        .iter()
        .fold(0_u64, |value, &bit| value << 1 | u64::from(bit));
    u32::try_from(value - 1).ok()
}

fn unescape(escaped: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(escaped.len());
    let mut zeros = 0;
    for &byte in escaped {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

fn escape(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len());
    let mut zeros = 0;
    for &byte in rbsp {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sps_of(unit: &[u8]) -> &[u8] {
        let after = &unit[START_CODE.len()..];
        let end = after.windows(4).position(|w| w == START_CODE).unwrap();
        &after[..end]
    }

    #[test]
    fn the_ipad_s_parameter_set_claims_profile_66_and_nothing_after_it_changes() {
        let unit = &crate::ipad::units()[0];
        let sps = sps_of(unit);
        assert_eq!(sps[1], HIGH);
        let claimed = as_baseline(unit);
        assert_eq!(sps_of(&claimed)[1], BASELINE);
        assert_eq!(sps_of(&claimed)[2..4], sps[2..4]);
        let rest = START_CODE.len() + sps.len();
        assert_eq!(
            claimed[START_CODE.len() + sps_of(&claimed).len()..],
            unit[rest..]
        );
    }

    #[test]
    fn a_stream_with_no_high_profile_parameter_set_is_left_as_it_is() {
        let baseline = [
            0, 0, 0, 1, 0x67, BASELINE, 0xc0, 0x34, 0xac, 0, 0, 0, 1, 0x65, 0x88,
        ];
        assert!(matches!(as_baseline(&baseline), Cow::Borrowed(_)));
        assert!(matches!(
            as_baseline(&crate::ipad::units()[1]),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn a_high_profile_set_that_needs_its_profile_is_left_as_it_is() {
        // seq_parameter_set_id 0, then chroma_format_idc 0 (monochrome), which profile 66 has no field for.
        let grey = [0, 0, 0, 1, 0x67, HIGH, 0, 0x34, 0b1111_0010, 0x80];
        assert!(matches!(as_baseline(&grey), Cow::Borrowed(_)));
    }

    #[test]
    fn emulation_prevention_bytes_come_out_and_go_back() {
        let escaped = [7, 0, 0, 3, 1, 0, 0, 3, 0, 0, 3, 3];
        assert_eq!(unescape(&escaped), [7, 0, 0, 1, 0, 0, 0, 0, 3]);
        assert_eq!(escape(&unescape(&escaped)), escaped);
    }
}
