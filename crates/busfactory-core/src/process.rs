use std::io;
use std::process::{Child, Command, ExitStatus, Output, Stdio};

pub trait Run {
    fn run_output(&mut self) -> io::Result<Output>;
    fn run_status(&mut self) -> io::Result<ExitStatus>;
    fn run_spawn(&mut self, stdin: Stdio, stdout: Stdio, stderr: Stdio) -> io::Result<Child>;
}

#[allow(clippy::disallowed_methods)]
impl Run for Command {
    fn run_output(&mut self) -> io::Result<Output> {
        self.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
    }

    fn run_status(&mut self) -> io::Result<ExitStatus> {
        self.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    }

    fn run_spawn(&mut self, stdin: Stdio, stdout: Stdio, stderr: Stdio) -> io::Result<Child> {
        self.stdin(stdin).stdout(stdout).stderr(stderr).spawn()
    }
}

pub trait RunAsync {
    fn run_spawn(
        &mut self,
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> io::Result<tokio::process::Child>;
}

#[allow(clippy::disallowed_methods)]
impl RunAsync for tokio::process::Command {
    fn run_spawn(
        &mut self,
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> io::Result<tokio::process::Child> {
        self.stdin(stdin).stdout(stdout).stderr(stderr).spawn()
    }
}
