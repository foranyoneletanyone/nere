use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

use aes_gcm::aead::{OsRng, rand_core::RngCore};
use serde::{Deserialize, Serialize};
use tao::event_loop::EventLoopProxy;

use crate::AppEvent;

const CONNECT_TIMEOUT_MS: u64 = 250;
const IO_TIMEOUT_MS: u64 = 500;
const MAX_LINE_BYTES: usize = 65_536;

#[derive(Debug, Serialize, Deserialize)]
struct InstanceInfo {
    port: u16,
    token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ForwardPayload {
    token: String,
    urls: Vec<String>,
}

pub struct SingleInstanceGuard {
    info_path: PathBuf,
    token: String,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let should_remove = fs::read_to_string(&self.info_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<InstanceInfo>(&raw).ok())
            .map(|info| info.token == self.token)
            .unwrap_or(false);
        if should_remove {
            let _ = fs::remove_file(&self.info_path);
        }
    }
}

pub fn try_forward_to_existing(urls: &[String]) -> bool {
    try_forward_to_existing_at(&default_instance_file_path(), urls)
}

pub fn start_listener(proxy: EventLoopProxy<AppEvent>) -> Option<SingleInstanceGuard> {
    start_listener_at(default_instance_file_path(), move |urls| {
        let _ = proxy.send_event(AppEvent::ExternalOpen { urls });
    })
}

fn try_forward_to_existing_at(info_path: &Path, urls: &[String]) -> bool {
    let Ok(raw) = fs::read_to_string(info_path) else {
        return false;
    };
    let Ok(info) = serde_json::from_str::<InstanceInfo>(&raw) else {
        return false;
    };
    if info.port == 0 || info.token.is_empty() {
        return false;
    }

    let addr = SocketAddr::from(([127, 0, 0, 1], info.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(CONNECT_TIMEOUT_MS))
    else {
        return false;
    };

    let io_timeout = Some(Duration::from_millis(IO_TIMEOUT_MS));
    let _ = stream.set_read_timeout(io_timeout);
    let _ = stream.set_write_timeout(io_timeout);

    let payload = ForwardPayload {
        token: info.token,
        urls: urls.to_vec(),
    };
    let Ok(mut json) = serde_json::to_string(&payload) else {
        return false;
    };
    json.push('\n');

    if stream.write_all(json.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.flush();

    let mut reply = String::new();
    let mut reader = BufReader::new(stream);
    if reader.read_line(&mut reply).is_ok() && reply.trim() == "OK" {
        return true;
    }
    false
}

fn start_listener_at<F>(info_path: PathBuf, on_open: F) -> Option<SingleInstanceGuard>
where
    F: Fn(Vec<String>) + Send + 'static,
{
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = generate_token();

    if let Some(parent) = info_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }

    let info = InstanceInfo {
        port,
        token: token.clone(),
    };
    if let Ok(json) = serde_json::to_string(&info) {
        let _ = fs::write(&info_path, json);
    }

    let expected_token = token.clone();
    std::thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else {
                continue;
            };
            let io_timeout = Some(Duration::from_millis(IO_TIMEOUT_MS));
            let _ = stream.set_read_timeout(io_timeout);
            let _ = stream.set_write_timeout(io_timeout);

            let mut buf = Vec::new();
            let mut reader = BufReader::new(&stream);
            let mut limited = (&mut reader).take(MAX_LINE_BYTES as u64);
            use std::io::Read as _;
            let Ok(_) = limited.read_until(b'\n', &mut buf) else {
                continue;
            };

            let Ok(line) = std::str::from_utf8(&buf) else {
                continue;
            };
            let Ok(payload) = serde_json::from_str::<ForwardPayload>(line.trim()) else {
                continue;
            };

            if payload.token == expected_token {
                on_open(payload.urls);
                let _ = stream.write_all(b"OK\n");
                let _ = stream.flush();
            }
        }
    });

    Some(SingleInstanceGuard { info_path, token })
}

fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn default_instance_file_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("instance.json");
    }
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join("instance.json");
        }
    }
    PathBuf::from("instance.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn forwards_urls_to_running_listener_and_cleans_up_on_drop() {
        let path = std::env::temp_dir().join(format!(
            "nere_single_instance_test_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        assert!(!try_forward_to_existing_at(&path, &[]));

        let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let recv_clone = Arc::clone(&received);
        let guard = start_listener_at(path.clone(), move |urls| {
            if let Ok(mut list) = recv_clone.lock() {
                list.extend(urls);
            }
        })
        .expect("listener should start");

        assert!(path.exists());
        let urls = vec!["file:///C:/Users/test/doc.pdf".to_string()];
        assert!(try_forward_to_existing_at(&path, &urls));

        let got = received.lock().unwrap().clone();
        assert_eq!(got, urls);

        drop(guard);
        assert!(!path.exists());
    }
}
