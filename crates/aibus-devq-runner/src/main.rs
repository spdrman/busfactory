//! `devq-runner`, baked into worker images (#416). Until it has a body it refuses to run, so a
//! container built from this can never look like a success.
#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    eprintln!("devq-runner: not built yet");
    std::process::ExitCode::from(aibus_devq_core::outcome::exit::NOT_BUILT)
}
