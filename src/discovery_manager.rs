use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PROBE_MESSAGE: &[u8] = b"DISCOVER_GPUI1\n";
const INCREMENT_PREFIX: &str = "INCREMENT:";
const DEFAULT_SCAN_START: u16 = 18080;
const DEFAULT_SCAN_END: u16 = 18120;

#[derive(Clone, Debug)]
pub struct DiscoveredApp {
    pub host: String,
    pub port: u16,
    pub instance_id: String,
}

#[derive(Clone, Debug)]
pub struct DiscoverySnapshot {
    pub enabled: bool,
    pub port: u16,
    pub peers: Vec<DiscoveredApp>,
    pub last_error: Option<String>,
}

#[derive(Clone)]
pub struct DiscoveryManager {
    inner: Arc<Mutex<DiscoveryState>>,
}

struct DiscoveryState {
    app_id: String,
    instance_id: String,
    enabled: bool,
    port: u16,
    peers: Vec<DiscoveredApp>,
    last_error: Option<String>,
    server: Option<ServerRuntime>,
    remote_increment_subscribers: Arc<Mutex<Vec<Sender<u64>>>>,
}

struct ServerRuntime {
    running_port: u16,
    stop_tx: Sender<()>,
    join_handle: JoinHandle<()>,
}

impl DiscoveryManager {
    pub fn new(app_id: &str, port: u16) -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let instance_id = format!("{}-{}", std::process::id(), timestamp);

        Self {
            inner: Arc::new(Mutex::new(DiscoveryState {
                app_id: app_id.to_string(),
                instance_id,
                enabled: false,
                port,
                peers: Vec::new(),
                last_error: None,
                server: None,
                remote_increment_subscribers: Arc::new(Mutex::new(Vec::new())),
            })),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.inner.lock().expect("discovery state poisoned");
        state.enabled = enabled;
        reconcile_server(&mut state);
    }

    pub fn set_port(&self, port: u16) {
        let mut state = self.inner.lock().expect("discovery state poisoned");
        state.port = port;
        reconcile_server(&mut state);
    }

    pub fn refresh_peers(&self) {
        let (enabled, app_id, instance_id, self_port) = {
            let state = self.inner.lock().expect("discovery state poisoned");
            (
                state.enabled,
                state.app_id.clone(),
                state.instance_id.clone(),
                state.port,
            )
        };

        if !enabled {
            let mut state = self.inner.lock().expect("discovery state poisoned");
            state.peers.clear();
            state.last_error = None;
            return;
        }

        let mut peers = Vec::new();
        let mut last_error = None;

        for port in DEFAULT_SCAN_START..=DEFAULT_SCAN_END {
            if port == self_port {
                continue;
            }

            match probe_port(&app_id, &instance_id, Ipv4Addr::LOCALHOST, port) {
                Ok(Some(peer)) => peers.push(peer),
                Ok(None) => {}
                Err(err) => {
                    last_error = Some(err);
                }
            }
        }

        peers.sort_by_key(|peer| (peer.host.clone(), peer.port, peer.instance_id.clone()));
        peers.dedup_by(|a, b| {
            a.host == b.host && a.port == b.port && a.instance_id == b.instance_id
        });

        let mut state = self.inner.lock().expect("discovery state poisoned");
        state.peers = peers;
        state.last_error = last_error;
    }

    pub fn snapshot(&self) -> DiscoverySnapshot {
        let state = self.inner.lock().expect("discovery state poisoned");
        DiscoverySnapshot {
            enabled: state.enabled,
            port: state.port,
            peers: state.peers.clone(),
            last_error: state.last_error.clone(),
        }
    }

    pub fn subscribe_remote_increments(&self) -> Receiver<u64> {
        let (tx, rx) = mpsc::channel();
        let subscribers = {
            let state = self.inner.lock().expect("discovery state poisoned");
            state.remote_increment_subscribers.clone()
        };
        let mut guard = subscribers.lock().expect("subscriber list poisoned");
        guard.push(tx);
        rx
    }

    pub fn broadcast_increment_to_peers(&self, delta: u64) -> Result<usize, String> {
        let (enabled, peers) = {
            let state = self.inner.lock().expect("discovery state poisoned");
            (state.enabled, state.peers.clone())
        };

        if !enabled || peers.is_empty() {
            return Ok(0);
        }

        let mut sent = 0usize;
        let mut last_error = None;

        for peer in peers {
            match send_increment(&peer.host, peer.port, delta) {
                Ok(()) => sent += 1,
                Err(err) => last_error = Some(err),
            }
        }

        if sent == 0 {
            Err(last_error.unwrap_or_else(|| "未能发送到任何同伴".to_string()))
        } else {
            Ok(sent)
        }
    }
}

impl Drop for DiscoveryState {
    fn drop(&mut self) {
        stop_server_if_running(self);
    }
}

fn reconcile_server(state: &mut DiscoveryState) {
    if !state.enabled {
        stop_server_if_running(state);
        state.last_error = None;
        return;
    }

    if let Some(server) = &state.server
        && server.running_port == state.port
    {
        return;
    }

    stop_server_if_running(state);

    match start_server(
        state.app_id.clone(),
        state.instance_id.clone(),
        state.port,
        state.remote_increment_subscribers.clone(),
    ) {
        Ok(server) => {
            state.server = Some(server);
            state.last_error = None;
        }
        Err(err) => {
            state.server = None;
            state.last_error = Some(format!("监听端口失败: {err}"));
        }
    }
}

fn stop_server_if_running(state: &mut DiscoveryState) {
    if let Some(server) = state.server.take() {
        let _ = server.stop_tx.send(());
        let _ = server.join_handle.join();
    }
}

fn start_server(
    app_id: String,
    instance_id: String,
    port: u16,
    remote_increment_subscribers: Arc<Mutex<Vec<Sender<u64>>>>,
) -> std::io::Result<ServerRuntime> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))?;
    listener.set_nonblocking(true)?;

    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let join_handle = thread::spawn(move || {
        loop {
            if stop_rx.try_recv().is_ok() {
                break;
            }

            match listener.accept() {
                Ok((mut stream, _addr)) => {
                    let _ = handle_connection(
                        &mut stream,
                        &app_id,
                        &instance_id,
                        port,
                        &remote_increment_subscribers,
                    );
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(30));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });

    Ok(ServerRuntime {
        running_port: port,
        stop_tx,
        join_handle,
    })
}

fn handle_connection(
    stream: &mut TcpStream,
    app_id: &str,
    instance_id: &str,
    port: u16,
    remote_increment_subscribers: &Arc<Mutex<Vec<Sender<u64>>>>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_millis(200)))?;

    let mut buf = [0u8; 64];
    let n = stream.read(&mut buf)?;
    let message = &buf[..n];
    if message == PROBE_MESSAGE {
        let payload = format!("APP_ID:{app_id}\nINSTANCE_ID:{instance_id}\nPORT:{port}\n");
        stream.write_all(payload.as_bytes())?;
        return Ok(());
    }

    let text = String::from_utf8_lossy(message);
    if let Some(value) = text.trim().strip_prefix(INCREMENT_PREFIX) {
        let delta = value.trim().parse::<u64>().unwrap_or(1);
        notify_remote_increment_subscribers(remote_increment_subscribers, delta);
        stream.write_all(b"OK\n")?;
    }

    Ok(())
}

fn notify_remote_increment_subscribers(
    subscribers: &Arc<Mutex<Vec<Sender<u64>>>>,
    delta: u64,
) {
    let mut guard = subscribers.lock().expect("subscriber list poisoned");
    guard.retain(|tx| tx.send(delta).is_ok());
}

fn probe_port(
    app_id: &str,
    self_instance_id: &str,
    host: Ipv4Addr,
    port: u16,
) -> Result<Option<DiscoveredApp>, String> {
    let addr = SocketAddr::from((host, port));
    let timeout = Duration::from_millis(120);
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(stream) => stream,
        Err(_) => return Ok(None),
    };

    stream
        .set_read_timeout(Some(Duration::from_millis(220)))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_millis(220)))
        .map_err(|err| err.to_string())?;

    stream
        .write_all(PROBE_MESSAGE)
        .map_err(|err| format!("发送探测请求失败: {err}"))?;

    let mut response = [0u8; 256];
    let n = stream
        .read(&mut response)
        .map_err(|err| format!("读取探测响应失败: {err}"))?;
    if n == 0 {
        return Ok(None);
    }

    let text = String::from_utf8_lossy(&response[..n]);
    let response_app_id = find_line_value(&text, "APP_ID:");
    let instance_id = find_line_value(&text, "INSTANCE_ID:");
    let response_port = find_line_value(&text, "PORT:")
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(port);

    if response_app_id.as_deref() != Some(app_id) {
        return Ok(None);
    }

    let instance_id = match instance_id {
        Some(value) if value != self_instance_id => value,
        _ => return Ok(None),
    };

    Ok(Some(DiscoveredApp {
        host: host.to_string(),
        port: response_port,
        instance_id,
    }))
}

fn find_line_value(text: &str, prefix: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix).map(|value| value.trim().to_string()))
}

fn send_increment(host: &str, port: u16, delta: u64) -> Result<(), String> {
    let host_ip = host
        .parse::<Ipv4Addr>()
        .map_err(|err| format!("无效地址 {host}: {err}"))?;
    let addr = SocketAddr::from((host_ip, port));
    let timeout = Duration::from_millis(160);

    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|err| format!("连接同伴失败({host}:{port}): {err}"))?;
    stream
        .set_read_timeout(Some(Duration::from_millis(220)))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_millis(220)))
        .map_err(|err| err.to_string())?;

    let request = format!("{INCREMENT_PREFIX}{delta}\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("发送加一请求失败: {err}"))?;

    let mut ack = [0u8; 16];
    let _ = stream.read(&mut ack);
    Ok(())
}
