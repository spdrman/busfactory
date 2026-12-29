#![forbid(unsafe_code)]

fn main() {
    let setup = busfactory_rigyard_wf::admit::Setup::from_env();
    let code = busfactory_rigyard_wf::admit::run(&setup, std::io::stdin(), &mut std::io::stdout());
    std::process::exit(code);
}
