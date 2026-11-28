use crate::error::{Error, Result};
use crate::model::{
    default_scan_path, OutputFormat, ScanRegion, ScanRequest, DEFAULT_BRIDGE_PORT,
    DEFAULT_ESCL_PORT, DEFAULT_SOAP_PORT,
};
use crate::probe::{self, split_host_port};
use crate::scan;
use crate::store::Store;
use crate::transport::{Transport, UreqTransport};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "hp-m177",
    version,
    about = "Add and scan the HP Color LaserJet Pro MFP M177fw without replacing the AirPrint queue"
)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Browse LAN printer/scanner advertisements (Bonjour).
    Discover {
        #[arg(long, default_value_t = 3)]
        timeout: u64,
    },
    /// Probe a host and persist it as a scanner (IP or hostname).
    Add {
        /// Hostname or IPv4 address, optionally `host:soap-port`.
        host: String,
        #[arg(long)]
        soap_port: Option<u16>,
        #[arg(long)]
        escl_port: Option<u16>,
    },
    /// List scanners saved in the local device store.
    List,
    /// Run a scan using a saved scanner (default: the last one added).
    Scan {
        #[arg(long, default_value = "platen")]
        source: String,
        #[arg(long, default_value = "color")]
        color: String,
        #[arg(long, default_value_t = 300)]
        dpi: u32,
        #[arg(long, default_value = "jpeg")]
        format: String,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        device: Option<String>,
        /// Crop in 1/1000 inch: x,y,width,height
        #[arg(long)]
        region: Option<String>,
        /// Print `progress: <phase>` lines on stderr while scanning
        /// (connecting, waiting-for-other-job, warming-up, scanning, saving).
        #[arg(long)]
        progress: bool,
    },
    /// Cancel jobs this client left on the scanner (never other computers' jobs).
    Release {
        #[arg(long)]
        device: Option<String>,
    },
    /// Probe a host without saving it.
    Probe {
        host: String,
        #[arg(long)]
        soap_port: Option<u16>,
        #[arg(long)]
        escl_port: Option<u16>,
    },
    /// Add an AirPrint queue only if one does not already exist.
    AddPrinter { host: Option<String> },
    /// Serve a local eSCL / AirScan endpoint for Image Capture.
    Bridge {
        #[arg(long, default_value_t = DEFAULT_BRIDGE_PORT)]
        port: u16,
        #[arg(long)]
        no_advertise: bool,
        /// Address to listen on: a host (then `--port` applies) or `host:port`.
        #[arg(long)]
        bind: Option<String>,
    },
}

/// `--bind` may be a full `host:port` or just a host (then `--port` applies).
fn bind_address(bind: Option<&str>, port: u16) -> String {
    match bind {
        None => format!("127.0.0.1:{port}"),
        Some(b) if b.parse::<std::net::SocketAddr>().is_ok() => b.to_string(),
        Some(b) => match b.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V6(v6)) => format!("[{v6}]:{port}"),
            _ => format!("{b}:{port}"),
        },
    }
}

pub fn parse_from<I, T>(iter: I) -> Result<Cli>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    Cli::try_parse_from(iter).map_err(|e| Error::msg(e.to_string()))
}

pub fn run(cli: Cli, store: &mut Store, transport: &dyn Transport, out: &mut dyn Write) -> Result<i32> {
    match cli.cmd {
        Command::Discover { timeout } => {
            let found = crate::discovery::browse_lan(Duration::from_secs(timeout))?;
            if found.is_empty() {
                writeln!(out, "No IPP/scanner advertisements seen in {timeout}s.")?;
            }
            for d in &found {
                let mark = if crate::discovery::likely_m177(d) {
                    "  (likely M177fw)"
                } else {
                    ""
                };
                writeln!(
                    out,
                    "{name}  {host}:{port}  {svc}{mark}",
                    name = d.name,
                    host = d.host,
                    port = d.port,
                    svc = d.service
                )?;
            }
            Ok(0)
        }
        Command::Add {
            host,
            soap_port,
            escl_port,
        } => {
            let device = add_by_address(store, transport, &host, soap_port, escl_port)?;
            writeln!(
                out,
                "Added scanner {id} ({name}) at {host} via {job:?}",
                id = device.id,
                name = device.name,
                host = device.host,
                job = device.job
            )?;
            Ok(0)
        }
        Command::List => {
            for d in store.list() {
                writeln!(
                    out,
                    "{id}\t{name}\t{host}\t{job:?}",
                    id = d.id,
                    name = d.name,
                    host = d.host,
                    job = d.job
                )?;
            }
            if store.list().is_empty() {
                writeln!(out, "(no scanners; run hp-m177 add <ip>)")?;
            }
            Ok(0)
        }
        Command::Scan {
            source,
            color,
            dpi,
            format,
            output,
            device,
            region,
            progress,
        } => {
            let rec = match device {
                Some(id) => store.get(&id)?,
                None => store.default_device()?,
            };
            let req = ScanRequest {
                source: crate::model::ScanSource::parse(&source)?,
                color: crate::model::ColorMode::parse(&color)?,
                dpi,
                format: OutputFormat::parse(&format)?,
                output: output.clone(),
                region: region.as_deref().map(ScanRegion::parse).transpose()?,
            };
            let dest = output.unwrap_or_else(|| default_scan_path(req.format));
            let scanned = if progress {
                scan::scan_with_progress(transport, &rec, &req, |p| {
                    eprintln!("progress: {}", p.token());
                })?
            } else {
                scan::scan(transport, &rec, &req)?
            };
            let path = scan::write_output(&scanned, &dest)?;
            writeln!(
                out,
                "Wrote {} ({} bytes, {} {} {}dpi)",
                path.display(),
                scanned.bytes.len(),
                scanned.source,
                scanned.color,
                scanned.dpi
            )?;
            Ok(0)
        }
        Command::Release { device } => {
            let rec = match device {
                Some(id) => store.get(&id)?,
                None => store.default_device()?,
            };
            let n = scan::release_own_jobs(transport, &rec);
            writeln!(out, "Cancelled {n} abandoned hp-m177 job(s) on {}", rec.host)?;
            Ok(0)
        }
        Command::Probe {
            host,
            soap_port,
            escl_port,
        } => {
            let (h, p) = split_host_port(&host, soap_port.unwrap_or(DEFAULT_SOAP_PORT));
            let soap_p = soap_port.unwrap_or(p);
            let escl_p = escl_port.unwrap_or(DEFAULT_ESCL_PORT);
            let probe = probe::probe_host_ports(transport, &h, soap_p, escl_p)?;
            writeln!(out, "host: {}", probe.host)?;
            writeln!(out, "name: {}", probe.name)?;
            writeln!(out, "escl_caps: {}", probe.escl_caps)?;
            writeln!(out, "escl_jobs: {}", probe.escl_jobs)?;
            writeln!(out, "soap: {:?}", probe.soap.is_some())?;
            writeln!(out, "preferred: {:?}", probe.preferred)?;
            if let Some(c) = &probe.soap {
                writeln!(
                    out,
                    "soap.details: platen={} adf={} colors={:?} formats={:?} state={}",
                    c.platen, c.adf, c.colors, c.formats, c.state
                )?;
            }
            Ok(0)
        }
        Command::AddPrinter { host } => {
            let host = match host {
                Some(h) => h,
                None => store.default_device()?.host,
            };
            match crate::printadd::add_printer_if_missing(&host)? {
                crate::model::PrintAddOutcome::LeftExisting { queue } => {
                    writeln!(out, "Left existing print queue {queue} in place.")?;
                }
                crate::model::PrintAddOutcome::Added { queue, uri } => {
                    writeln!(out, "Added AirPrint queue {queue} -> {uri}")?;
                }
                crate::model::PrintAddOutcome::Skipped { reason } => {
                    writeln!(out, "Skipped add-printer: {reason}")?;
                }
            }
            Ok(0)
        }
        Command::Bridge {
            port,
            no_advertise,
            bind,
        } => {
            let bind = bind_address(bind.as_deref(), port);
            let device = store.default_device().ok();
            let (instance, ty) = match &device {
                Some(d) => (
                    crate::model::airscan_instance_name(&d.name),
                    d.name.clone(),
                ),
                None => (
                    crate::APP_DISPLAY_NAME.to_string(),
                    crate::PRODUCT_NAME.to_string(),
                ),
            };
            let facade = crate::facade::EsclFacade::bind(&bind, device)?;
            facade.refresh_adf_from_device();
            writeln!(
                out,
                "eSCL listening on {}/eSCL/ScannerCapabilities",
                facade.url()
            )?;
            let _adv = if no_advertise {
                None
            } else {
                match crate::advertise::Advertisement::start_with_ty(
                    facade.addr.port(),
                    &instance,
                    &ty,
                )
                {
                    Ok(a) => {
                        writeln!(out, "Advertised _uscan._tcp (rs=eSCL, is=platen,adf)")?;
                        Some(a)
                    }
                    Err(e) => {
                        writeln!(out, "Bonjour advertisement failed ({e}); HTTP eSCL still works")?;
                        None
                    }
                }
            };
            writeln!(out, "Press Ctrl+C to stop.")?;
            let _ = out.flush();
            // Park the CLI thread; the facade runs in its own thread.
            loop {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
    }
}

/// Probe `host` and persist a usable device record. Shared by CLI and GUI.
pub fn add_by_address(
    store: &mut Store,
    transport: &dyn Transport,
    host: &str,
    soap_port: Option<u16>,
    escl_port: Option<u16>,
) -> Result<crate::model::DeviceRecord> {
    let (h, parsed_port) = split_host_port(host, soap_port.unwrap_or(DEFAULT_SOAP_PORT));
    let soap_p = soap_port.unwrap_or(parsed_port);
    let escl_p = escl_port.unwrap_or(DEFAULT_ESCL_PORT);
    let probe = probe::probe_host_ports(transport, &h, soap_p, escl_p)?;
    let device = probe.into_device()?;
    store.upsert(device)
}

pub fn run_with_env<I, T>(args: I) -> Result<i32>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        // `--help`, `help` and `--version` are answers, not errors.
        Err(e)
            if matches!(
                e.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            print!("{e}");
            return Ok(0);
        }
        Err(e) => return Err(Error::msg(e.to_string())),
    };
    let mut store = Store::from_env_or_default()?;
    let transport = UreqTransport::default();
    let mut stdout = std::io::stdout();
    run(cli, &mut store, &transport, &mut stdout)
}

#[cfg(test)]
mod bind_tests {
    use super::bind_address;

    #[test]
    fn bind_takes_a_host_alone_or_a_full_address() {
        assert_eq!(bind_address(None, 8090), "127.0.0.1:8090");
        assert_eq!(bind_address(Some("127.0.0.1"), 8090), "127.0.0.1:8090");
        assert_eq!(bind_address(Some("0.0.0.0:9000"), 8090), "0.0.0.0:9000");
        assert_eq!(bind_address(Some("::1"), 8090), "[::1]:8090");
        assert_eq!(bind_address(Some("localhost"), 8090), "localhost:8090");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_from_applies_scan_defaults_and_reports_errors() {
        let cli = parse_from(["hp-m177", "scan"]).unwrap();
        match cli.cmd {
            Command::Scan {
                source,
                color,
                dpi,
                format,
                output,
                device,
                region,
                progress,
            } => {
                assert_eq!((source.as_str(), color.as_str(), dpi), ("platen", "color", 300));
                assert_eq!(format, "jpeg");
                assert!(output.is_none() && device.is_none() && region.is_none() && !progress);
            }
            other => panic!("expected scan, got {other:?}"),
        }
        match parse_from(["hp-m177", "bridge"]).unwrap().cmd {
            Command::Bridge { port, no_advertise, bind } => {
                assert_eq!(port, DEFAULT_BRIDGE_PORT);
                assert!(!no_advertise && bind.is_none());
            }
            other => panic!("expected bridge, got {other:?}"),
        }
        let err = parse_from(["hp-m177", "scan", "--dpi", "x"]).unwrap_err().to_string();
        assert!(err.contains("invalid value 'x'"), "{err}");
    }

    /// `run()` output forwarded line-by-line from the thread that runs it.
    struct ChanWriter(std::sync::mpsc::Sender<String>, Vec<u8>);

    impl Write for ChanWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.1.extend_from_slice(buf);
            while let Some(i) = self.1.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.1.drain(..=i).collect();
                let _ = self.0.send(String::from_utf8_lossy(&line).trim_end().to_string());
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// `hp-m177 bridge` never returns, so it runs on a thread that is left
    /// parked when the test ends (a child process would be killed before it
    /// could report coverage). Returns the printed lines up to "Press Ctrl+C".
    fn start_bridge_in_process(store: Store) -> Vec<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut store = store;
            let cli = parse_from(["hp-m177", "bridge", "--no-advertise", "--bind", "127.0.0.1:0"])
                .unwrap();
            let mut out = ChanWriter(tx, Vec::new());
            let _ = run(cli, &mut store, &UreqTransport::default(), &mut out);
        });
        let mut lines = Vec::new();
        while let Ok(line) = rx.recv_timeout(Duration::from_secs(20)) {
            let done = line.starts_with("Press Ctrl+C");
            lines.push(line);
            if done {
                break;
            }
        }
        lines
    }

    fn temp_store(label: &str) -> Store {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Store::open(std::env::temp_dir().join(format!("hp-m177-clirun-{label}-{n}"))).unwrap()
    }

    #[test]
    fn bridge_subcommand_serves_the_saved_scanner() {
        let fake = crate::fake::FakeDevice::start().unwrap();
        let mut store = temp_store("bridge");
        let t = UreqTransport::default();
        add_by_address(&mut store, &t, &fake.host(), Some(fake.port()), Some(fake.port())).unwrap();
        let lines = start_bridge_in_process(store);
        assert_eq!(lines.len(), 2, "{lines:?}");
        let origin = lines[0]
            .strip_prefix("eSCL listening on ")
            .and_then(|s| s.strip_suffix("/eSCL/ScannerCapabilities"))
            .unwrap_or_else(|| panic!("{lines:?}"));
        assert_eq!(lines[1], "Press Ctrl+C to stop.");
        let caps = t.get(&format!("{origin}/eSCL/ScannerCapabilities")).unwrap().text();
        assert!(caps.contains("M177fw"), "{caps}");
    }

    #[test]
    fn bridge_subcommand_without_scanner_uses_product_name() {
        let lines = start_bridge_in_process(temp_store("bridge-empty"));
        let origin = lines[0]
            .strip_prefix("eSCL listening on ")
            .and_then(|s| s.strip_suffix("/eSCL/ScannerCapabilities"))
            .unwrap_or_else(|| panic!("{lines:?}"));
        let caps = UreqTransport::default()
            .get(&format!("{origin}/eSCL/ScannerCapabilities"))
            .unwrap()
            .text();
        assert!(caps.contains(crate::PRODUCT_NAME), "{caps}");
    }
}
