use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket},
    sync::Arc,
    time::Duration,
};

use ciut_core::{Language, Log, Preset, WebConfig};
use tokio::sync::Notify;

use crate::{access::Access, api, folder::Folder, store::App};

/// How often the server looks for old files and for jobs that are over a limit.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

pub struct Options {
    /// Port 0 means any free port.
    pub address: SocketAddr,
    /// More names under which browsers reach the server, such as the one of a reverse proxy.
    pub hosts: Vec<String>,
    pub limits: WebConfig,
    /// The preset that the page selects first.
    pub preset: Preset,
    /// The language of the page, until the user chooses another one.
    pub language: Language,
    /// Lets everyone with the token use the internet connection of this computer.
    pub allow_download: bool,
}

/// Stops a running server from another thread.
#[derive(Clone, Default)]
pub struct Stop(Arc<Notify>);

impl Stop {
    pub fn stop(&self) {
        self.0.notify_one();
    }
}

pub struct Server {
    listener: TcpListener,
    address: SocketAddr,
    app: App,
}

impl Server {
    pub fn bind(options: Options, log: Arc<Log>) -> io::Result<Self> {
        let listener = TcpListener::bind(options.address)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let network = !address.ip().is_loopback();
        let access = Access::new(address.port(), network, options.hosts)?;
        let app = App::new(
            access,
            Folder::new()?,
            options.limits,
            options.preset,
            options.language,
            options.allow_download,
            log,
        );
        Ok(Self {
            listener,
            address,
            app,
        })
    }

    /// The address for the browser. It contains the token, so it must not go into a log.
    pub fn url(&self) -> String {
        let mut address = self.address;
        if address.ip().is_unspecified() {
            address.set_ip(network_address().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        }
        format!("http://{address}/?token={}", self.app.access.token())
    }

    /// Runs until `stop`. Then it cancels all jobs and deletes all files.
    pub fn run(self, stop: &Stop) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let app = Arc::new(self.app);
        let result = runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(self.listener)?;
            tokio::spawn(check_limits(Arc::clone(&app)));
            let server = axum::serve(listener, api::router(Arc::clone(&app)));
            tokio::select! {
                result = server.into_future() => result,
                () = stop.0.notified() => Ok(()),
            }
        });
        // Closes the connections, which would otherwise keep the files open.
        runtime.shutdown_timeout(Duration::from_secs(2));
        result
    }
}

async fn check_limits(app: Arc<App>) {
    loop {
        tokio::time::sleep(CHECK_INTERVAL).await;
        let app = Arc::clone(&app);
        let _ = tokio::task::spawn_blocking(move || app.check_limits()).await;
    }
}

/// The address of this computer in its network. A UDP socket sends nothing when it connects, it
/// only chooses the way.
fn network_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // Reserved for documentation, so nobody has this address.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}
