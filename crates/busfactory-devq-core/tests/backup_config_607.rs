use busfactory_devq_core::config::DevqConfig;

#[test]
fn the_backup_section_reads_with_the_issue_defaults() {
    let config: DevqConfig = toml::from_str(
        "[server.backup]\nto = \"/mnt/mars/devq-backups\"\n",
    )
    .unwrap();
    let backup = config.server.backup.unwrap();
    assert_eq!(backup.to.to_str(), Some("/mnt/mars/devq-backups"));
    assert_eq!(backup.every, "15m");
    assert_eq!(backup.keep, 96);
    assert_eq!(backup.drill_image, None);
}

#[test]
fn an_unreadable_interval_is_refused_by_validation() {
    let mut config = DevqConfig::default();
    config.server.backup = Some(busfactory_devq_core::config::Backup {
        to: "/x".into(),
        every: "whenever".into(),
        keep: 4,
        drill_image: None,
    });
    assert!(config.validate().is_err());
    config.server.backup.as_mut().unwrap().every = "15m".into();
    assert!(config.validate().is_ok());
    config.server.backup.as_mut().unwrap().keep = 0;
    assert!(config.validate().is_err());
}
