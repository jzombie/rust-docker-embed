#![doc = include_str!("../README.md")]
//! Serve a sync Muxio RPC server over an axum WebSocket.
//!
//! The sync server (`muxio-sync-rpc-server`) speaks blocking
//! `Read`/`Write` halves; a WebSocket speaks messages. This crate
//! owns the bridge between them: binary WebSocket messages pump
//! into the server's reader half over a channel, and its emit
//! chunks pump back out as binary messages. Dropping either
//! direction's sender ends that half (EOF for the reader), which
//! is how a socket close terminates the sync server.
//!
//! Per connection, the caller registers its handlers on the
//! endpoint through the closure passed to [`MuxioWsService::handle_socket`]
//! (see [`register`]), then the server starts. Live connections
//! are kept in a weak registry so handlers can push server-to-client
//! notifications to every *other* client with
//! [`MuxioWsService::notify_others`], excluding the sender through
//! its [`SelfHandle`] slot.

use std::{
    future::Future,
    io::{self, Read, Write},
    sync::{Arc, Mutex, Weak},
};

use docker_embed_extras::axum;
use docker_embed_extras::axum::extract::ws::WebSocket;
use docker_embed_extras::futures_executor;
use docker_embed_extras::futures_util::{SinkExt, StreamExt};
use docker_embed_extras::muxio_rpc_service_caller::prebuffered::RpcCallPrebuffered;
use docker_embed_extras::muxio_rpc_service_endpoint::{
    RpcServiceEndpoint, RpcServiceEndpointInterface,
};
use docker_embed_extras::muxio_sync_rpc_server::RpcSyncServer;
use docker_embed_extras::tokio;

/// One connection's own server handle, filled in once its server
/// starts. Handlers capture a clone and pass it as the `exclude`
/// argument to [`MuxioWsService::notify_others`] so notifications
/// skip the sender.
pub type SelfHandle = Arc<Mutex<Option<Weak<RpcSyncServer>>>>;

/// Bridge service state: the live-connection registry shared by
/// every socket this service handles.
#[derive(Default)]
pub struct MuxioWsService {
    connections: Arc<Mutex<Vec<Weak<RpcSyncServer>>>>,
}

impl MuxioWsService {
    pub fn new() -> Self {
        MuxioWsService {
            connections: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Bridge one upgraded WebSocket to a fresh sync Muxio server:
    /// call `register` with the connection's endpoint (before the
    /// server starts routing), then serve until the socket closes.
    /// Blocks the calling task for the life of the connection.
    pub async fn handle_socket<F>(&self, socket: WebSocket, register: F)
    where
        F: FnOnce(&Arc<RpcServiceEndpoint<()>>, &SelfHandle) -> Result<(), String> + Send + 'static,
    {
        use tokio::sync::mpsc::unbounded_channel;

        let (to_sync_tx, to_sync_rx) = unbounded_channel::<Vec<u8>>();
        let (to_ws_tx, to_ws_rx) = unbounded_channel::<Vec<u8>>();

        let (mut ws_tx, mut ws_rx) = socket.split();
        let pump_in = tokio::spawn(async move {
            while let Some(Ok(message)) = ws_rx.next().await {
                match message {
                    axum::extract::ws::Message::Binary(bytes) => {
                        if to_sync_tx.send(bytes.to_vec()).is_err() {
                            break;
                        }
                    }
                    axum::extract::ws::Message::Text(text) => {
                        if to_sync_tx.send(text.as_bytes().to_vec()).is_err() {
                            break;
                        }
                    }
                    axum::extract::ws::Message::Close(_) => break,
                    // Pings are answered by axum's WebSocket; nothing to relay.
                    axum::extract::ws::Message::Ping(_) | axum::extract::ws::Message::Pong(_) => {}
                }
            }
            // Dropping to_sync_tx signals EOF to the sync reader.
        });
        let pump_out = tokio::spawn(async move {
            let mut to_ws_rx = to_ws_rx;
            while let Some(chunk) = to_ws_rx.recv().await {
                if ws_tx
                    .send(axum::extract::ws::Message::Binary(chunk.into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        // The sync server blocks on reads/writes, so it runs on a
        // blocking thread where the channel ends use their blocking
        // operations.
        let connections = Arc::clone(&self.connections);
        let _ = tokio::task::spawn_blocking(move || {
            run_connection(
                Box::new(ChannelReader::new(to_sync_rx)),
                Box::new(ChannelWriter(to_ws_tx)),
                connections,
                register,
            );
        })
        .await;

        let _ = pump_in.await;
        let _ = pump_out.await;
    }

    /// Push a notification to every connected client except the
    /// sender (identified by its self-slot). Excluding the sender
    /// matters: this runs inside the sender's request handler, on
    /// its reader thread: a notification call to itself would
    /// wait for a response that only that same thread could read.
    /// The sender instead learns the outcome from the RPC response.
    ///
    /// Async (awaited from the handler) rather than block_on: the
    /// handler already runs inside the sync server's block_on, and
    /// futures-executor panics on nested block_on. Awaiting here is
    /// safe because each notification's response is driven by that
    /// client's own reader thread, not this one.
    pub async fn notify_others<M>(&self, label: &str, input: M::Input, exclude: &SelfHandle)
    where
        M: RpcCallPrebuffered,
        M::Input: Clone,
    {
        let own = lock(exclude).clone();
        let clients: Vec<Arc<RpcSyncServer>> = lock(&self.connections)
            .iter()
            .filter_map(|weak| weak.upgrade())
            .filter(|client| {
                !own.as_ref()
                    .is_some_and(|own| own.ptr_eq(&Arc::downgrade(client)))
            })
            .collect();
        eprintln!("muxio: notifying {} client(s) of {label}", clients.len());
        for client in &clients {
            if let Err(err) = M::call(&**client, input.clone()).await {
                eprintln!("warning: {label} notification to a client failed: {err:?}");
            }
        }
    }
}

/// Register one prebuffered handler on an endpoint, blocking on
/// the async registration (registration happens outside the sync
/// server's own execution, so a plain `block_on` is safe here).
pub fn register<F, Fut>(
    endpoint: &RpcServiceEndpoint<()>,
    method_id: u64,
    handler: F,
) -> Result<(), String>
where
    F: Fn(Vec<u8>, ()) -> Fut + Send + Sync + 'static,
    Fut:
        Future<Output = Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>>> + Send + 'static,
{
    futures_executor::block_on(endpoint.register_prebuffered(method_id, handler))
        .map_err(|err| err.to_string())
}

/// Run one Muxio sync server over the bridged byte halves until
/// the reader reaches EOF (socket closed). Blocks the calling
/// (blocking-pool) thread for the life of the connection.
fn run_connection<F>(
    read: Box<dyn Read + Send>,
    write: Box<dyn Write + Send>,
    connections: Arc<Mutex<Vec<Weak<RpcSyncServer>>>>,
    register: F,
) where
    F: FnOnce(&Arc<RpcServiceEndpoint<()>>, &SelfHandle) -> Result<(), String>,
{
    let setup = RpcSyncServer::setup(read, write);
    let endpoint = setup.endpoint();
    // Filled in with this connection's own server handle once it
    // starts, so notifications can exclude the sender.
    let self_handle: SelfHandle = Arc::new(Mutex::new(None));

    if let Err(message) = register(&endpoint, &self_handle) {
        eprintln!("warning: could not register Muxio handlers: {message}");
        return;
    }

    let server = setup.start();
    {
        let weak = Arc::downgrade(&server);
        *lock(&self_handle) = Some(weak.clone());
        lock(&connections).push(weak);
    }
    server.join_reader();
    drop(server);
    lock(&connections).retain(|weak| weak.upgrade().is_some());
}

/// Read half for the sync Muxio server: each channel item is one
/// WebSocket binary message; an empty channel is EOF.
struct ChannelReader {
    rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl ChannelReader {
    fn new(rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) -> Self {
        ChannelReader {
            rx,
            pending: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.pending.len() {
            match self.rx.blocking_recv() {
                Some(chunk) => {
                    self.pending = chunk;
                    self.pos = 0;
                }
                None => return Ok(0),
            }
        }
        let n = (self.pending.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Write half for the sync Muxio server: every emit chunk becomes
/// one channel item, pumped out as one binary WebSocket frame.
struct ChannelWriter(tokio::sync::mpsc::UnboundedSender<Vec<u8>>);

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Unbounded sends never block, so the sync writer can use
        // the plain synchronous send from its blocking thread.
        self.0
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ws pump closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_bridge_round_trips_bytes() {
        use tokio::sync::mpsc::unbounded_channel;

        let (tx, rx) = unbounded_channel::<Vec<u8>>();
        let writer = std::thread::spawn(move || {
            let mut w = ChannelWriter(tx);
            w.write_all(b"hello ").unwrap();
            w.write_all(b"muxio").unwrap();
        });
        let mut reader = ChannelReader::new(rx);
        let mut got = Vec::new();
        reader.read_to_end(&mut got).unwrap();
        writer.join().unwrap();
        assert_eq!(got, b"hello muxio");
    }
}
