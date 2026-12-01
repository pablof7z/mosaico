use super::*;

#[test]
fn pi_installation_requires_the_current_owned_extension() {
    let temp = tempfile::tempdir().unwrap();
    let h = harness("pi", temp.path().join("mosaico"));
    write_text(
        &h.config_path.join("index.ts"),
        "export default function stale() {}\n",
    )
    .unwrap();
    assert!(!is_installed(&h));

    pi::install(&h, &InstallOpts::default(), false).unwrap();
    assert!(is_installed(&h));
    for (name, source) in PI_EXTENSION_FILES {
        assert_eq!(
            std::fs::read_to_string(h.config_path.join(name)).unwrap(),
            *source
        );
    }

    pi::install(
        &h,
        &InstallOpts::uninstall(Some("pi".to_string()), false),
        false,
    )
    .unwrap();
    assert!(!h.config_path.exists());
}
