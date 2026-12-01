use super::*;

#[test]
fn pi_is_a_canonical_harness_and_default_target() {
    let pi = Harness::from_str("pi");
    assert_eq!(pi.as_str(), "pi");
    assert_eq!(pi.agent_slug(), "pi");
}
