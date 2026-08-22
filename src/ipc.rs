use crate::state::State;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub struct Shared {
    pub state: Mutex<State>,
    pub wake: Condvar,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        })
    }
}

pub struct BoundSocket {
    pub listener: UnixListener,
    path: PathBuf,
}

impl Drop for BoundSocket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn bind(path: &Path) -> io::Result<BoundSocket> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "socket has no parent directory",
        )
    })?;
    let parent_existed = parent.exists();
    fs::create_dir_all(parent)?;
    // Never chmod an arbitrary existing directory supplied with --socket
    // (notably /tmp). The default lumenbind directory is newly created.
    if !parent_existed || parent.file_name().is_some_and(|name| name == "lumenbind") {
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    match UnixListener::bind(path) {
        Ok(listener) => {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(BoundSocket {
                listener,
                path: path.to_owned(),
            })
        }
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            if UnixStream::connect(path).is_ok() {
                Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another lumenbind daemon is active",
                ))
            } else if fs::symlink_metadata(path)?.file_type().is_socket() {
                fs::remove_file(path)?;
                let listener = UnixListener::bind(path)?;
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
                Ok(BoundSocket {
                    listener,
                    path: path.to_owned(),
                })
            } else {
                Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "socket path exists and is not a Unix socket",
                ))
            }
        }
        Err(error) => Err(error),
    }
}

pub fn serve(socket: BoundSocket, shared: Arc<Shared>) -> io::Result<()> {
    for stream in socket.listener.incoming() {
        match stream {
            Ok(stream) => {
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || {
                    let _ = handle(stream, &shared);
                });
            }
            Err(error) => eprintln!("lumenbind: socket accept failed: {error}"),
        }
    }
    Ok(())
}

fn handle(mut stream: UnixStream, shared: &Shared) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut request)?;
    let response = execute(request.trim(), shared);
    writeln!(stream, "{response}")
}

pub fn execute(request: &str, shared: &Shared) -> String {
    let mut parts = request.split_ascii_whitespace();
    let command = parts.next().unwrap_or("");
    match command {
        "CHANGE" => {
            let Some(delta) = parts.next().and_then(|v| v.parse::<i32>().ok()) else {
                return "ERR invalid delta".into();
            };
            if parts.next().is_some() {
                return "ERR invalid request".into();
            }
            shared.state.lock().unwrap().change(delta);
            shared.wake.notify_one();
            "OK accepted".into()
        }
        "SET" => {
            let Some(value) = parts
                .next()
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| *v <= 100)
            else {
                return "ERR invalid brightness".into();
            };
            if parts.next().is_some() {
                return "ERR invalid request".into();
            }
            shared.state.lock().unwrap().set(value);
            shared.wake.notify_one();
            "OK accepted".into()
        }
        "GET" => shared.state.lock().unwrap().applied.map_or_else(
            || "ERR brightness is not known".into(),
            |v| format!("OK {v}"),
        ),
        "STATUS" => format!("OK {}", shared.state.lock().unwrap().status()),
        "REFRESH" => refresh(shared),
        _ => "ERR invalid request".into(),
    }
}

fn refresh(shared: &Shared) -> String {
    let mut state = shared.state.lock().unwrap();
    if !state.connected {
        return format!(
            "ERR {}",
            state
                .last_error
                .as_deref()
                .unwrap_or("display is disconnected")
        );
    }
    state.refresh_requested += 1;
    let request = state.refresh_requested;
    shared.wake.notify_one();
    while state.refresh_completed < request {
        state = shared.wake.wait(state).unwrap();
    }
    match state
        .refresh_result
        .clone()
        .unwrap_or_else(|| Err("refresh failed".into()))
    {
        Ok(value) => format!("OK {value}"),
        Err(error) => format!("ERR {error}"),
    }
}

pub fn request(path: &Path, command: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    writeln!(stream, "{command}")?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    Ok(response.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    fn temp_socket() -> PathBuf {
        std::env::temp_dir().join(format!(
            "lumenbind-ipc-{}-{}/lumenbind/control.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn commands_modify_state() {
        let shared = Shared::new();
        assert_eq!(execute("CHANGE 20", &shared), "OK accepted");
        assert_eq!(execute("SET 44", &shared), "OK accepted");
        assert_eq!(shared.state.lock().unwrap().target, Some(44));
        assert!(execute("SET 101", &shared).starts_with("ERR"));
        assert!(execute("STATUS", &shared).contains("target=44"));
        assert_eq!(execute("REFRESH", &shared), "ERR display is disconnected");
    }

    #[test]
    fn stale_socket_is_recovered_and_permissions_are_private() {
        let path = temp_socket();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stale = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            // Some build sandboxes prohibit AF_UNIX bind entirely. The same
            // test runs normally under nextest outside that restriction.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("could not create stale socket: {error}"),
        };
        drop(stale);
        let bound = bind(&path).unwrap();
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        match bind(&path) {
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::AddrInUse),
            Ok(_) => panic!("second daemon unexpectedly acquired the socket"),
        }
        drop(bound);
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn concurrent_socket_changes_are_not_lost() {
        let path = temp_socket();
        let bound = match bind(&path) {
            Ok(bound) => bound,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("could not bind test socket: {error}"),
        };
        let shared = Shared::new();
        let server_state = Arc::clone(&shared);
        let server = std::thread::spawn(move || {
            for _ in 0..25 {
                let (stream, _) = bound.listener.accept().unwrap();
                handle(stream, &server_state).unwrap();
            }
        });
        let clients: Vec<_> = (0..25)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    assert_eq!(request(&path, "CHANGE 1").unwrap(), "OK accepted")
                })
            })
            .collect();
        for client in clients {
            client.join().unwrap();
        }
        server.join().unwrap();
        assert_eq!(shared.state.lock().unwrap().pending_delta, 25);
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
    }
}
