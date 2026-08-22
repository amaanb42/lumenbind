use crate::{daemon, ipc};
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}
#[derive(Debug, Clone, Copy)]
enum ErrorKind {
    Arguments,
    Runtime,
}

impl Error {
    fn arguments(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Arguments,
            message: message.into(),
        }
    }
    fn runtime(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Runtime,
            message: message.into(),
        }
    }
    pub fn exit_code(&self) -> u8 {
        match self.kind {
            ErrorKind::Runtime => 1,
            ErrorKind::Arguments => 2,
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}

pub fn run(args: impl IntoIterator<Item = OsString>) -> Result<(), Error> {
    let args: Vec<String> = args
        .into_iter()
        .map(|v| {
            v.into_string()
                .map_err(|_| Error::arguments("arguments must be UTF-8"))
        })
        .collect::<Result<_, _>>()?;
    let (socket, positional) = parse_global(&args[1..])?;
    let Some(command) = positional.first().map(String::as_str) else {
        return Err(Error::arguments(usage()));
    };
    match command {
        "daemon" if positional.len() == 1 => {
            daemon::run(&socket).map_err(|e| Error::runtime(e.to_string()))
        }
        "change" if positional.len() == 2 => {
            let delta = positional[1]
                .parse::<i32>()
                .map_err(|_| Error::arguments("signed delta must be an integer"))?;
            client(&socket, &format!("CHANGE {delta}"), false)
        }
        "set" if positional.len() == 2 => {
            let value = positional[1]
                .parse::<u8>()
                .ok()
                .filter(|v| *v <= 100)
                .ok_or_else(|| Error::arguments("brightness must be in 0..100"))?;
            client(&socket, &format!("SET {value}"), false)
        }
        "get" if positional.len() == 1 => client(&socket, "GET", true),
        "refresh" if positional.len() == 1 => client(&socket, "REFRESH", true),
        "status" if positional.len() == 1 => client(&socket, "STATUS", true),
        "help" | "--help" | "-h" if positional.len() == 1 => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(Error::arguments(usage())),
    }
}

fn parse_global(args: &[String]) -> Result<(PathBuf, Vec<String>), Error> {
    let mut socket = None;
    let mut positional = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--socket" {
            index += 1;
            let path = args
                .get(index)
                .ok_or_else(|| Error::arguments("--socket requires a path"))?;
            socket = Some(PathBuf::from(path));
        } else if let Some(path) = args[index].strip_prefix("--socket=") {
            if path.is_empty() {
                return Err(Error::arguments("--socket requires a path"));
            }
            socket = Some(PathBuf::from(path));
        } else {
            positional.push(args[index].clone());
        }
        index += 1;
    }
    Ok((socket.unwrap_or_else(default_socket), positional))
}

fn default_socket() -> PathBuf {
    if let Some(path) = env::var_os("LUMENBIND_SOCKET") {
        return path.into();
    }
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/user").join(proc_uid().to_string()))
        .join("lumenbind/control.sock")
}

// std does not expose geteuid; parsing /proc keeps the dependency surface at
// i2cdev alone and is only a fallback when XDG_RUNTIME_DIR is absent.
fn proc_uid() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find(|line| line.starts_with("Uid:"))
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|uid| uid.parse().ok())
        })
        .unwrap_or(0)
}

fn client(socket: &std::path::Path, request: &str, print: bool) -> Result<(), Error> {
    let response = ipc::request(socket, request).map_err(|error| {
        Error::runtime(format!(
            "cannot contact daemon at {}: {error}",
            socket.display()
        ))
    })?;
    if let Some(value) = response.strip_prefix("OK") {
        if print {
            println!("{}", value.trim_start());
        }
        Ok(())
    } else {
        Err(Error::runtime(
            response
                .strip_prefix("ERR ")
                .unwrap_or(&response)
                .to_owned(),
        ))
    }
}

fn usage() -> &'static str {
    "usage: lumenbind [--socket PATH] <daemon|change DELTA|set VALUE|get|refresh|status>"
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bad_set_is_argument_error() {
        let e = run(["lumenbind".into(), "set".into(), "101".into()]).unwrap_err();
        assert_eq!(e.exit_code(), 2);
    }
    #[test]
    fn missing_command_is_argument_error() {
        assert_eq!(run(["lumenbind".into()]).unwrap_err().exit_code(), 2);
    }
    #[test]
    fn socket_flag_can_follow_command() {
        let (path, args) =
            parse_global(&["status".into(), "--socket".into(), "/tmp/l.sock".into()]).unwrap();
        assert_eq!(path, PathBuf::from("/tmp/l.sock"));
        assert_eq!(args, ["status"]);
    }
}
