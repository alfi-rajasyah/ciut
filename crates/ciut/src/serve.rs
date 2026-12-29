use std::{
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    process::ExitCode,
    sync::Arc,
};

use ciut_core::{Config, Log, parse_size};
use ciut_web::{Options, Server, Stop};

use crate::exit;

#[derive(clap::Args)]
pub struct Args {
    /// Port of the page. The default is 8080, or the port in the configuration file
    #[arg(long)]
    port: Option<u16>,

    /// Address to listen on. 0.0.0.0 lets other computers in your network connect
    #[arg(long, value_name = "ADDRESS", default_value_t = Ipv4Addr::LOCALHOST.into())]
    host: IpAddr,

    /// Name under which browsers open the page, such as the one of your reverse proxy
    #[arg(long, value_name = "NAME")]
    allow_host: Vec<String>,

    /// Largest file that the page accepts, such as 500MB
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    max_upload: Option<u64>,

    /// Let the page download videos with yt-dlp, but never from this computer or its network
    #[arg(long)]
    allow_download: bool,
}

pub fn run(args: Args, config: &Config, log: &Arc<Log>) -> ExitCode {
    let mut limits = config.web.clone();
    limits.max_upload = args.max_upload.unwrap_or(limits.max_upload);
    let address = SocketAddr::new(args.host, args.port.unwrap_or(limits.port));
    let options = Options {
        address,
        hosts: args.allow_host,
        limits,
        preset: config.preset,
        language: config.language,
        allow_download: args.allow_download,
    };
    let server = match Server::bind(options, Arc::clone(log)) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("ciut: cannot start on {address}: {error}");
            if error.kind() == ErrorKind::AddrInUse {
                eprintln!("ciut: another program uses this port, choose one with --port");
            }
            return ExitCode::from(exit::FAILED);
        }
    };

    let stop = Stop::default();
    let on_signal = stop.clone();
    let _ = ctrlc::set_handler(move || on_signal.stop());

    if !args.host.is_loopback() {
        eprintln!(
            "Warning: other computers can reach this page. It has no HTTPS, so others in the \
             network can read the token and your files. Use a VPN or a reverse proxy with HTTPS."
        );
    }
    crate::run::print_line(&format!("Open {}", server.url()));
    eprintln!("Everyone with this address can use the page. Press Ctrl+C to stop.");

    match server.run(&stop) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ciut: {error}");
            ExitCode::from(exit::FAILED)
        }
    }
}
