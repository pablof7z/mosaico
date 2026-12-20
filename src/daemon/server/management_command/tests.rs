use super::*;

#[tokio::test]
async fn management_channel_labels_are_public_paths_or_generic() {
    let state = DaemonState::new_for_test().await;
    state.install_test_group_delivery(crate::fabric::nip29::view::TestGroupDelivery::new([
        crate::fabric::nip29::view::TestGroup::new("root").metadata("general", "", "", 1),
        crate::fabric::nip29::view::TestGroup::new("opaque-child")
            .metadata("review", "", "root", 2),
    ]));

    assert_eq!(channel_label(&state, "opaque-child"), "#root/review");
    assert_eq!(
        channel_label(&state, "unknown-internal-id"),
        "a channel with unavailable public path"
    );
}
