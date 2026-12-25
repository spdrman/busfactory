use std::ffi::OsString;
use std::io::Read;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const MARKER: &str = "--busfactory-internal-hook";

const GIVE_UP: Duration = Duration::from_secs(2);
const BODY_MAX: u64 = 1024 * 1024;

pub fn run(args: Vec<OsString>) -> u8 {
    let Some(socket) = args.into_iter().next() else {
        return 0;
    };
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut body = std::io::stdin().take(BODY_MAX);
        let relayed = UnixStream::connect(socket).and_then(|mut stream| {
            stream.set_read_timeout(Some(GIVE_UP))?;
            stream.set_write_timeout(Some(GIVE_UP))?;
            std::io::copy(&mut body, &mut stream)?;
            stream.shutdown(Shutdown::Write)?;
            stream.read_to_end(&mut Vec::new())
        });
        if relayed.is_err() {
            let _ = std::io::copy(&mut body, &mut std::io::sink());
        }
        let _ = done.send(());
    });
    let _ = finished.recv_timeout(GIVE_UP);
    0
}
