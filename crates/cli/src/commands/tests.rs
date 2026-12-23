use super::*;

fn tap(autonomous: bool) -> Verb {
    Verb::Tap(TapVerb {
        target: "Pay".into(),
        role: None,
        count: None,
        long: None,
        select: None,
        autonomous,
    })
}

#[test]
fn the_guard_is_off_only_by_the_flag_or_the_environment() {
    assert_eq!(guard_override(&tap(false), None, None), None);
    assert_eq!(guard_override(&tap(false), None, Some("on")), None);
    assert_eq!(guard_override(&tap(false), None, Some("")), None);
    assert_eq!(
        guard_override(&tap(true), None, None),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), None, Some("off")),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), None, Some("OFF")),
        Some(Approval::Autonomous)
    );
    assert_eq!(
        guard_override(&tap(false), Some(Approval::Once), None),
        Some(Approval::Once)
    );
}
