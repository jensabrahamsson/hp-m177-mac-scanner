//! Application logic for the native Mac GUI. The windowing layer (AppKit or
//! the Rust binary's smoke/headless path) calls these functions; they are
//! the same `add_by_address` / `scan` entry points the tests drive.

use crate::cli;
use crate::error::Result;
use crate::model::{DeviceRecord, ScanOutput, ScanRequest};
use crate::scan;
use crate::store::Store;
use crate::transport::{Transport, UreqTransport};
use std::path::PathBuf;

pub struct GuiApp {
    pub store: Store,
}

impl GuiApp {
    pub fn open(dir: impl AsRef<std::path::Path>) -> Result<Self> {
        Ok(Self {
            store: Store::open(dir)?,
        })
    }

    pub fn add_scanner(
        &mut self,
        transport: &dyn Transport,
        host: &str,
    ) -> Result<DeviceRecord> {
        cli::add_by_address(&mut self.store, transport, host, None, None)
    }

    pub fn devices(&self) -> &[DeviceRecord] {
        self.store.list()
    }

    pub fn scan(
        &self,
        transport: &dyn Transport,
        req: &ScanRequest,
    ) -> Result<(ScanOutput, PathBuf)> {
        let device = self.store.default_device()?;
        let dest = req.output.clone().unwrap_or_else(|| {
            crate::model::default_scan_path(req.format)
        });
        let out = scan::scan(transport, &device, req)?;
        let path = scan::write_output(&out, &dest)?;
        Ok((out, path))
    }

    /// Headless self-test used by `hp-m177-gui --smoke`.
    pub fn smoke(config_dir: impl AsRef<std::path::Path>, host: &str, dest: PathBuf) -> Result<PathBuf> {
        let mut app = Self::open(config_dir)?;
        let transport = UreqTransport::default();
        app.add_scanner(&transport, host)?;
        let req = ScanRequest {
            output: Some(dest.clone()),
            ..ScanRequest::default()
        };
        let (_out, path) = app.scan(&transport, &req)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeDevice;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("hp-m177-guiapp-{label}-{n}"));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn scan_before_add_says_how_to_add() {
        let app = GuiApp::open(temp_dir("noscan")).unwrap();
        assert!(app.devices().is_empty());
        let err = app
            .scan(&UreqTransport::default(), &ScanRequest::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains("hp-m177 add"), "{err}");
    }

    #[test]
    fn add_lists_device_and_smoke_writes_the_file() {
        let fake = FakeDevice::start().unwrap();
        let home = temp_dir("smoke");
        let host = format!("{}:{}", fake.host(), fake.port());
        let mut app = GuiApp::open(&home).unwrap();
        let rec = app.add_scanner(&UreqTransport::default(), &host).unwrap();
        assert_eq!(app.devices(), std::slice::from_ref(&rec));

        let dest = home.join("out").join("smoke.jpg");
        let path = GuiApp::smoke(&home, &host, dest.clone()).unwrap();
        assert_eq!(path, dest);
        assert!(crate::imagefmt::is_jpeg(&std::fs::read(&dest).unwrap()));
        assert_eq!(GuiApp::open(&home).unwrap().devices().len(), 1, "same host is upserted");
    }

    #[test]
    fn smoke_reports_unreachable_scanner() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let home = temp_dir("dead");
        let err = GuiApp::smoke(&home, &format!("127.0.0.1:{port}"), home.join("x.jpg"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no usable scan protocol on 127.0.0.1"), "{err}");
        assert!(!home.join("x.jpg").exists());
    }
}
