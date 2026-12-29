use busfactory_rigyard_wf::machine::Machine;

const GB: u64 = 1 << 30;
const TOTAL: u64 = 48 * GB;

fn parse(text: &str) -> Machine {
    Machine::parse(text, Some(TOTAL)).unwrap()
}

#[test]
fn zero_slots_is_the_number_of_cores_and_any_other_number_is_itself_859() {
    assert_eq!(parse("slots = 0").effective(12, Some(TOTAL)).slots, 12);
    assert_eq!(parse("").effective(6, Some(TOTAL)).slots, 6);
    assert_eq!(parse("slots = 7").effective(12, Some(TOTAL)).slots, 7);
    assert_eq!(parse("slots = 1").effective(12, Some(TOTAL)).slots, 1);
}

#[test]
fn zero_memory_is_seventy_percent_of_the_computer_and_a_number_is_that_many_gb_859() {
    assert_eq!(
        parse("memory_gb = 0").effective(4, Some(TOTAL)).limit,
        Some(TOTAL / 100 * 70)
    );
    assert_eq!(
        parse("memory_gb = 3").effective(4, Some(TOTAL)).limit,
        Some(3 * GB)
    );
    assert_eq!(parse("memory_gb = 0").effective(4, None).limit, None);
    assert_eq!(
        parse("memory_gb = 3").effective(4, None).limit,
        Some(3 * GB)
    );
}

#[test]
fn a_missing_reserve_is_two_gb_or_a_quarter_and_zero_is_zero_859() {
    assert_eq!(parse("").effective(4, Some(TOTAL)).reserve, 2 * GB);
    assert_eq!(parse("").effective(4, Some(4 * GB)).reserve, GB);
    assert_eq!(parse("").effective(4, None).reserve, 2 * GB);
    assert_eq!(parse("reserve_gb = 0").effective(4, Some(TOTAL)).reserve, 0);
    assert_eq!(
        parse("reserve_gb = 3").effective(4, Some(TOTAL)).reserve,
        3 * GB
    );
}

#[test]
fn the_protected_projects_are_read_as_wave_factory_reads_them_859() {
    let machine = parse("slots = 2\n[[project]]\npath = \"/a/b\"\n[[project]]\npath = \"/c\"\n");
    let paths: Vec<_> = machine
        .projects
        .iter()
        .map(|p| p.path.display().to_string())
        .collect();
    assert_eq!(paths, ["/a/b", "/c"]);
}

#[test]
fn what_wave_factory_refuses_is_refused_here_too_859() {
    for (text, why) in [
        ("slotz = 1", "unknown field"),
        ("slots = 5000", "1024 at most"),
        ("memory_gb = 900", "only 48 GB"),
        ("[[project]]\npath = \"relative\"\n", "absolute"),
        ("memory_gb = 2\nreserve_gb = 2", "never be room"),
    ] {
        let error = Machine::parse(text, Some(TOTAL)).unwrap_err();
        assert!(error.contains(why), "{text:?} gave {error}");
    }
}

#[test]
fn a_broken_file_means_the_defaults_and_a_reason_and_a_missing_one_means_the_defaults_859() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("machine.toml");
    let (machine, wrong) = Machine::in_force(&file, Some(TOTAL));
    assert_eq!((machine, wrong), (Machine::default(), None));
    std::fs::write(&file, "slots = \"many\"").unwrap();
    let (machine, wrong) = Machine::in_force(&file, Some(TOTAL));
    assert_eq!(machine, Machine::default());
    assert!(wrong.unwrap().contains("slots"));
    std::fs::write(&file, "slots = 3").unwrap();
    assert_eq!(Machine::load(&file, Some(TOTAL)).unwrap().slots, 3);
}
