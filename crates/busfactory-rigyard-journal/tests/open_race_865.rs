use std::sync::{Arc, Barrier};

use busfactory_rigyard_journal::Journal;

#[test]
fn several_processes_opening_a_fresh_journal_at_once_all_get_it_865() {
    for round in 0..30 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let gate = Arc::new(Barrier::new(8));
        let openers: Vec<_> = (0..8)
            .map(|_| {
                let (path, gate) = (path.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    Journal::open(&path).map(|_| ()).map_err(|e| e.to_string())
                })
            })
            .collect();
        for opener in openers {
            assert_eq!(opener.join().unwrap(), Ok(()), "round {round}");
        }
        assert!(Journal::open(&path).unwrap().check().unwrap().is_empty());
    }
}
