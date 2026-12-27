use anyhow::{Context, Result, bail, ensure};
use lact_schema::{Pong, Request, Response};
use std::{
    env, fs,
    io::{self, ErrorKind, Read, Write},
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
const SOCKET_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READY_TIMEOUT: Duration = Duration::from_secs(30);

fn desktop_uid(value: &str) -> Result<u32> {
    let uid = value.parse::<u32>().context("invalid COREPILOT_UID")?;
    ensure!(uid != 0 && uid != u32::MAX, "a desktop user is required");
    Ok(uid)
}

fn remaining_time(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| io::Error::new(ErrorKind::TimedOut, "GPU service readiness check timed out"))
}

fn ping(mut stream: UnixStream, deadline: Instant) -> Result<()> {
    let mut request = serde_json::to_vec(&Request::Ping)?;
    request.push(b'\n');
    stream.set_write_timeout(Some(remaining_time(deadline)?))?;
    stream.write_all(&request)?;

    let mut reply = [0; 4096];
    let mut received = 0;
    while received < reply.len() {
        stream.set_read_timeout(Some(remaining_time(deadline)?))?;
        match stream.read(&mut reply[received..]) {
            Ok(0) => break,
            Ok(count) => {
                let end = received + count;
                if let Some(newline) = reply[received..end].iter().position(|&byte| byte == b'\n') {
                    remaining_time(deadline)?;
                    let reply = &reply[..=received + newline];
                    return match serde_json::from_slice::<Response<Pong>>(reply)? {
                        Response::Ok(Pong) => Ok(()),
                        Response::Error(err) => bail!("GPU service initialization failed: {err}"),
                    };
                }
                received = end;
            }
            // A socket read timeout may surface as EAGAIN on Linux.
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                ) => {}
            Err(err) => return Err(err.into()),
        }
    }
    bail!("incomplete GPU service response");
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
                ) && started.elapsed() < SOCKET_CONNECT_TIMEOUT =>
            {
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err.into()),
        }
    };
    // LACT binds before it initializes the GPU controllers. Let the same
    // connection wait for its response using the rest of the startup budget.
    ping(stream, started + READY_TIMEOUT)?;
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
    use std::io::{BufRead, BufReader};

    const PONG: &[u8] = b"{\"status\":\"ok\",\"data\":null}\n";

    #[test]
    fn valid_desktop_identity() {
        assert_eq!(desktop_uid("1000").unwrap(), 1000);
        for invalid in ["", "0", "-1", "4294967295", "u1000"] {
            assert!(desktop_uid(invalid).is_err());
        }
    }

    fn check_ping(
        timeout: Duration,
        respond: impl FnOnce(UnixStream) + Send + 'static,
    ) -> Result<()> {
        let (client, server) = UnixStream::pair()?;
        let peer = thread::spawn(move || {
            server
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut req = String::new();
            BufReader::new(&server).read_line(&mut req).unwrap();
            assert_eq!(
                serde_json::from_str::<Request>(&req).unwrap(),
                Request::Ping
            );
            respond(server);
        });
        let result = ping(client, Instant::now() + timeout);
        peer.join().unwrap();
        result
    }

    #[test]
    fn waits_for_protocol_response() {
        let check_reply = |reply: &'static [u8]| {
            check_ping(Duration::from_secs(1), move |mut server| {
                server.write_all(reply).unwrap();
            })
        };
        check_reply(PONG).unwrap();
        assert!(check_reply(&PONG[..PONG.len() - 1]).is_err());
        assert!(check_reply(b"{}\n").is_err());

        let result = check_ping(Duration::from_secs(1), |mut server| {
            let response = Response::<Pong>::from(anyhow::anyhow!("driver initialization failed"));
            serde_json::to_writer(&mut server, &response).unwrap();
            server.write_all(b"\n").unwrap();
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .starts_with("GPU service initialization failed:")
        );
    }

    #[test]
    fn accepts_pong_after_delayed_startup() {
        check_ping(Duration::from_secs(1), |mut server| {
            thread::sleep(Duration::from_millis(50));
            let (first, last) = PONG.split_at(12);
            server.write_all(first).unwrap();
            thread::sleep(Duration::from_millis(20));
            server.write_all(last).unwrap();
        })
        .unwrap();
    }

    #[test]
    fn partial_reply_cannot_extend_readiness_deadline() {
        let result = check_ping(Duration::from_millis(200), |mut server| {
            for chunk in PONG.chunks(4) {
                if server.write_all(chunk).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(60));
            }
        });
        assert_eq!(
            result
                .unwrap_err()
                .downcast_ref::<io::Error>()
                .unwrap()
                .kind(),
            ErrorKind::TimedOut
        );
    }

    #[test]
    fn rejects_oversized_reply() {
        let result = check_ping(Duration::from_secs(1), |mut server| {
            let mut reply = vec![b' '; 4096];
            reply.extend_from_slice(PONG);
            server.write_all(&reply).unwrap();
        });
        assert_eq!(
            result.unwrap_err().to_string(),
            "incomplete GPU service response"
        );
    }
}
