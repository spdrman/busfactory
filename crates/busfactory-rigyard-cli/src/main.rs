#![forbid(unsafe_code)]

fn main() {
    std::process::exit(busfactory_rigyard_cli::cli::main_code(
        std::env::args_os().collect(),
    ));
}
