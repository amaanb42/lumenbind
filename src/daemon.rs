use crate::MIN_COMMAND_INTERVAL;
use crate::ddc::{self, LinuxMonitor};
use crate::discovery;
use crate::ipc::{self, Shared};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub fn run(socket: &Path) -> io::Result<()> {
    // Binding precedes all hardware access, keeping status/control available
    // while the display is absent and making single-instance detection atomic.
    let socket = ipc::bind(socket)?;
    let shared = Shared::new();
    let worker_state = Arc::clone(&shared);
    thread::Builder::new()
        .name("lumenbind-ddc".into())
        .spawn(move || worker(worker_state))?;
    eprintln!("lumenbind: daemon ready");
    ipc::serve(socket, shared)
}

fn worker(shared: Arc<Shared>) {
    let mut backoff = Duration::from_millis(250);
    loop {
        match connect() {
            Ok((path, mut monitor, actual, last_command)) => {
                eprintln!("lumenbind: connected on {}", path.display());
                shared.state.lock().unwrap().connected_at(path, actual);
                shared.wake.notify_all();
                backoff = Duration::from_millis(250);
                if let Err(error) = connected_loop(&shared, &mut monitor, last_command) {
                    eprintln!("lumenbind: display connection lost: {error}");
                    shared.state.lock().unwrap().disconnected(error.to_string());
                    shared.wake.notify_all();
                }
            }
            Err(error) => {
                let message = error.to_string();
                let mut state = shared.state.lock().unwrap();
                if state.last_error.as_deref() != Some(&message) {
                    eprintln!("lumenbind: {message}; retrying");
                }
                state.disconnected(message);
                shared.wake.notify_all();
            }
        }
        // State notifications must not collapse reconnect backoff during a
        // key-repeat burst while the display is asleep.
        let deadline = Instant::now() + backoff;
        let mut guard = shared.state.lock().unwrap();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next_guard, timeout) = shared.wake.wait_timeout(guard, remaining).unwrap();
            guard = next_guard;
            if timeout.timed_out() {
                break;
            }
        }
        drop(guard);
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

fn connect() -> Result<(std::path::PathBuf, LinuxMonitor, u8, Instant), Box<dyn std::error::Error>>
{
    let path = discovery::discover()?;
    let mut monitor = ddc::open_monitor(&path)?;
    let actual = monitor.get_brightness()?;
    Ok((path, monitor, actual, Instant::now()))
}

fn connected_loop(
    shared: &Shared,
    monitor: &mut LinuxMonitor,
    mut last_command: Instant,
) -> Result<(), ddc::DdcError> {
    loop {
        let mut state = shared.state.lock().unwrap();
        while state.target == state.applied && state.refresh_requested == state.refresh_completed {
            state = shared.wake.wait(state).unwrap();
        }
        let refresh = state.refresh_requested > state.refresh_completed;
        let refresh_id = state.refresh_requested;
        let generation = state.generation;
        let target = state.target;
        drop(state);

        let elapsed = last_command.elapsed();
        if elapsed < MIN_COMMAND_INTERVAL {
            thread::sleep(MIN_COMMAND_INTERVAL - elapsed);
        }
        if refresh {
            match monitor.get_brightness() {
                Ok(actual) => {
                    last_command = Instant::now();
                    let mut state = shared.state.lock().unwrap();
                    state.applied = Some(actual);
                    // Commands accepted while the physical read was active
                    // remain newer than (and therefore supersede) refresh.
                    if state.generation == generation {
                        state.target = Some(actual);
                        state.pending_delta = 0;
                    }
                    state.refresh_completed = refresh_id;
                    state.refresh_result = Some(Ok(actual));
                    state.last_error = None;
                    shared.wake.notify_all();
                }
                Err(error) => {
                    let message = error.to_string();
                    let mut state = shared.state.lock().unwrap();
                    state.refresh_completed = refresh_id;
                    state.refresh_result = Some(Err(message.clone()));
                    shared.wake.notify_all();
                    return Err(error);
                }
            }
        } else if let Some(value) = target {
            monitor.set_brightness(value)?;
            last_command = Instant::now();
            // A successful Set VCP transfer is considered applied. A target
            // that arrived during the write remains intact and runs next.
            shared.state.lock().unwrap().applied = Some(value);
        }
    }
}
