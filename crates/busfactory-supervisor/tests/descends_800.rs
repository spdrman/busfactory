#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use busfactory_supervisor::descends;

#[test]
fn issue_800_only_a_process_below_the_ancestor_descends_from_it() {
    let start = || {
        let mut shell = Command::new("/bin/sh")
            .args(["-c", "sleep 300 & echo $!; wait"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(shell.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        (shell, line.trim().parse::<u32>().unwrap())
    };
    let ((mut one, under_one), (mut two, under_two)) = (start(), start());
    let seen = [
        descends(under_one, one.id()),
        descends(under_two, two.id()),
        descends(under_two, one.id()),
        descends(under_one, two.id()),
        descends(one.id(), under_one),
        descends(one.id(), one.id()),
    ];
    for (shell, child) in [(&mut one, under_one), (&mut two, under_two)] {
        let _ = Command::new("kill").arg(child.to_string()).status();
        let _ = shell.kill();
        let _ = shell.wait();
    }
    assert_eq!(seen, [true, true, false, false, false, false]);
}
