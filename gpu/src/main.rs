use anyhow::{Context, Result, bail, ensure};
use lact_schema::{Pong, Request, Response};
use std::{
    env, fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt, chown},
        net::UnixStream,
    },
    path::Path,
    thread,
    time::{Duration, Instant},
};

const SOCKET: &str = "/run/corepilot-gpu/control.sock";
const CONFIG: &str = "/etc/corepilot/gpu";

fn desktop_uid(value: &str) -> Result<u32> {
    let uid = value.parse::<u32>().context("invalid COREPILOT_UID")?;
    ensure!(uid != 0 && uid != u32::MAX, "a desktop user is required");
    Ok(uid)
}

fn ping(mut stream: UnixStream) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(25)))?;
    serde_json::to_writer(&mut stream, &Request::Ping)?;
    stream.write_all(b"\n")?;
    let mut reply = String::new();
    BufReader::new(stream).take(4096).read_line(&mut reply)?;
    ensure!(reply.ends_with('\n'), "incomplete GPU service response");
    match serde_json::from_str::<Response<Pong>>(&reply)? {
        Response::Ok(Pong) => Ok(()),
        Response::Error(err) => bail!("GPU service initialization failed: {err}"),
    }
}

// systemd keeps the runtime directory private until LACT has applied its own
// socket permissions and can answer requests. Only then grant desktop access.
fn publish_socket(uid: u32) -> Result<()> {
    let path = Path::new(SOCKET);
    let started = Instant::now();
    let stream = loop {
        match UnixStream::connect(path) {
            Ok(stream) => break stream,
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                ) && started.elapsed() < Duration::from_secs(5) =>
            {
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err.into()),
        }
    };
    ping(stream)?;
    ensure!(
        path.symlink_metadata()?.file_type().is_socket(),
        "invalid GPU socket"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    chown(path, Some(uid), Some(0))?;
    fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o711))?;
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let mode = args.next();
    ensure!(args.next().is_none(), "unexpected arguments");
    if mode.as_deref() == Some("--version") {
        println!(
            "CorePilot GPU {} (LACT {})",
            env!("CARGO_PKG_VERSION"),
            lact_schema::GIT_COMMIT
        );
        return Ok(());
    }
    let uid = desktop_uid(&env::var("COREPILOT_UID")?)?;
    ensure!(
        env::var("LACT_DAEMON_SOCKET_PATH")? == SOCKET
            && env::var("LACT_DAEMON_CONFIG_DIR")? == CONFIG,
        "use corepilot-gpu.service to start the GPU controller"
    );
    match mode.as_deref() {
        Some("--ready") => publish_socket(uid),
        None => lact_daemon::run(),
        _ => bail!("unsupported operation"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_desktop_identity() {
        assert_eq!(desktop_uid("1000").unwrap(), 1000);
        for invalid in ["", "0", "-1", "4294967295", "u1000"] {
            assert!(desktop_uid(invalid).is_err());
        }
    }

    fn check_ping(reply: &'static [u8]) -> Result<()> {
        let (client, mut server) = UnixStream::pair()?;
        let peer = thread::spawn(move || {
            let mut req = String::new();
            BufReader::new(&server).read_line(&mut req).unwrap();
            assert_eq!(
                serde_json::from_str::<Request>(&req).unwrap(),
                Request::Ping
            );
            server.write_all(reply).unwrap();
        });
        let result = ping(client);
        peer.join().unwrap();
        result
    }

    #[test]
    fn waits_for_protocol_response() {
        check_ping(b"{\"status\":\"ok\",\"data\":null}\n").unwrap();
        assert!(check_ping(b"{\"status\":\"ok\",\"data\":null}").is_err());
        assert!(check_ping(b"{}\n").is_err());
    }
}
