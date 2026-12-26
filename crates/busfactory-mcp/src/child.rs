use busfactory_core::process::Run;
use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::Server;

pub(crate) struct Finished {
    pub(crate) code: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Finished {
    pub(crate) fn json(&self) -> Result<Value, String> {
        serde_json::from_str(self.stdout.trim()).map_err(|_| {
            format!(
                "busfactory answered with something that is not JSON, exit {}: {}",
                self.code,
                self.stderr.trim()
            )
        })
    }
}

pub(crate) struct ChildSpec {
    program: std::path::PathBuf,
    project: std::path::PathBuf,
    config: Option<std::path::PathBuf>,
}

impl Server {
    pub(crate) fn child_spec(&self) -> Result<ChildSpec, String> {
        Ok(ChildSpec {
            program: self
                .commands
                .clone()
                .ok_or("this server was started without a busfactory binary to run commands")?,
            project: self.project.clone(),
            config: self.paths.config_override.clone(),
        })
    }

    pub(crate) fn child_json(&self, args: &[String], wall: Duration) -> Result<Finished, String> {
        self.child_spec()?.run(args, wall, None)
    }
}

impl ChildSpec {
    pub(crate) fn run(
        &self,
        args: &[String],
        wall: Duration,
        mut stop: Option<Box<dyn FnMut() -> bool + Send>>,
    ) -> Result<Finished, String> {
        let mut command = Command::new(&self.program);
        command.arg("--cwd").arg(&self.project);
        if let Some(config) = &self.config {
            command.arg("--config").arg(config);
        }
        let mut child = command
            .arg("--json")
            .args(args)
            .env_remove("BUSFACTORY_I_KNOW")
            .run_spawn(Stdio::null(), Stdio::piped(), Stdio::piped())
            .map_err(|e| format!("could not start busfactory: {e}"))?;
        let drain = |mut stream: Box<dyn Read + Send>| {
            thread::spawn(move || {
                let mut kept = Vec::new();
                let _ = (&mut stream).take(1 << 20).read_to_end(&mut kept);
                let _ = std::io::copy(&mut stream, &mut std::io::sink());
                String::from_utf8_lossy(&kept).into_owned()
            })
        };
        let out = drain(Box::new(child.stdout.take().expect("piped")));
        let err = drain(Box::new(child.stderr.take().expect("piped")));
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None)
                    if started.elapsed() < wall && !stop.as_mut().is_some_and(|stop| stop()) =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let Some(status) = status else {
            return Err(format!(
                "busfactory did not finish in {} s and was stopped",
                wall.as_secs()
            ));
        };
        Ok(Finished {
            code: status.code().unwrap_or(-1),
            stdout: out.join().unwrap_or_default(),
            stderr: err.join().unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_stop_from_the_caller_ends_the_child_818k() {
        let home = busfactory_testkit::xdg_temp();
        let program = home.path().join("hang.sh");
        let pid = home.path().join("pid");
        std::fs::write(
            &program,
            format!("#!/bin/sh\necho $$ > {}\nexec sleep 25\n", pid.display()),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let spec = ChildSpec {
            program,
            project: home.path().to_path_buf(),
            config: None,
        };
        let began = Instant::now();
        let stop_after = Duration::from_millis(400);
        let done = spec.run(
            &[],
            Duration::from_secs(20),
            Some(Box::new(move || began.elapsed() > stop_after)),
        );
        assert!(done.is_err());
        assert!(began.elapsed() < Duration::from_secs(5));
        let child: u32 = std::fs::read_to_string(&pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = Command::new("kill")
            .args(["-0", child.to_string().as_str()])
            .run_status()
            .unwrap()
            .success();
        assert!(!alive, "the plan child {child} still runs");
    }
}
