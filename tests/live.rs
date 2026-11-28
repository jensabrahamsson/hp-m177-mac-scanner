//! End-to-end tests against a real scanner. Skipped unless asked for:
//!
//! ```text
//! HP_M177_LIVE_HOST=<scanner-ip> cargo test --locked --test live -- --ignored --test-threads=1
//! ```
//!
//! Put a sheet of paper on the glass and leave the ADF empty. Each test drives
//! the shipped `hp-m177` binary (and the bridge) the way a user would, then
//! checks the scanner is left with no job of ours: an orphaned WSD job is what
//! used to wedge the MFP until it was restarted.

use hp_m177::imagefmt;
use hp_m177::transport::{Transport, UreqTransport};
use hp_m177::wsd;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn host() -> String {
    std::env::var("HP_M177_LIVE_HOST")
        .expect("set HP_M177_LIVE_HOST=<scanner ip> to run the live tests")
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hp-m177"))
}

/// A private device store holding the live scanner, added through the CLI.
struct Home(PathBuf);

impl Home {
    fn new(tag: &str) -> Self {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("hp-m177-live-{tag}-{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        let home = Home(dir);
        let out = home.cmd().args(["add", &host()]).output().unwrap();
        assert!(out.status.success(), "add: {}", text(&out.stderr));
        home
    }

    fn cmd(&self) -> Command {
        let mut c = bin();
        c.env("HP_M177_HOME", &self.0);
        c
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn scan(&self, args: &[&str], dest: &Path) -> (Output, Duration) {
        let started = Instant::now();
        let out = self
            .cmd()
            .arg("scan")
            .args(args)
            .args(["--output", dest.to_str().unwrap()])
            .output()
            .unwrap();
        (out, started.elapsed())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn scanner_url() -> String {
    wsd::scanner_url(&host(), 3911)
}

/// Jobs this client owns that are still on the scanner.
fn our_jobs() -> Vec<wsd::ActiveJob> {
    let url = scanner_url();
    let ask = || {
        UreqTransport::default().execute(wsd::request(
            &url,
            wsd::ACTION_GET_ACTIVE_JOBS,
            wsd::get_active_jobs_xml(&url),
            Duration::from_secs(10),
        ))
    };
    let resp = ask().or_else(|_| ask()).expect("GetActiveJobs");
    wsd::parse_active_jobs(&resp.text())
        .into_iter()
        .filter(|j| j.owner.starts_with(wsd::JOB_OWNER))
        .collect()
}

fn assert_no_jobs_left() {
    let left = our_jobs();
    assert!(left.is_empty(), "jobs left on the scanner: {left:?}");
}

fn assert_jpeg(path: &Path, dpi: u32) {
    let bytes = std::fs::read(path).unwrap();
    assert!(imagefmt::is_jpeg(&bytes), "{} is not a JPEG", path.display());
    let (w, h) = imagefmt::jpeg_dimensions(&bytes).expect("JPEG dimensions");
    // The glass is 8.5 x 11.7 in; allow for firmware rounding.
    let dpi = wsd::resolution_for(dpi);
    let expect_w = (8.5 * dpi as f64) as u32;
    assert!(
        w.abs_diff(expect_w) <= expect_w / 20,
        "{dpi} dpi width {w} (expected ~{expect_w})"
    );
    assert!(h > w, "portrait page expected: {w}x{h}");
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn a_resolution_change_cycle_completes_and_leaves_no_job() {
    // Runs first (alphabetical): after the scanner has idled this is the
    // cold-start scan, so nothing touches 3911 before it.
    let home = Home::new("cycle");
    for dpi in [100u32, 600, 300, 100] {
        let dest = home.path(&format!("cycle-{dpi}.jpg"));
        let (out, took) = home.scan(&["--dpi", &dpi.to_string(), "--progress"], &dest);
        assert!(out.status.success(), "{dpi} dpi: {}", text(&out.stderr));
        assert_jpeg(&dest, dpi);
        eprintln!("{dpi} dpi in {took:?}");
        assert_no_jobs_left();
    }
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn every_output_format_and_color_mode_scans() {
    let home = Home::new("formats");
    for (format, color, check) in [
        ("pdf", "color", imagefmt::is_pdf as fn(&[u8]) -> bool),
        ("tiff", "gray", imagefmt::is_tiff),
        ("jpeg", "gray", imagefmt::is_jpeg),
        ("jpeg", "bw", imagefmt::is_jpeg),
    ] {
        let dest = home.path(&format!("f-{color}.{format}"));
        let (out, _) = home.scan(
            &["--dpi", "100", "--format", format, "--color", color],
            &dest,
        );
        assert!(out.status.success(), "{format}/{color}: {}", text(&out.stderr));
        let bytes = std::fs::read(&dest).unwrap();
        assert!(check(&bytes), "{format}/{color}: wrong file type");
        assert_no_jobs_left();
    }
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn a_scan_killed_during_calibration_does_not_wedge_the_scanner() {
    // The original bug: the client gives up while the MFP calibrates, the job
    // stays Pending, and every later scan times out until a restart.
    let home = Home::new("kill");
    let (warm, _) = home.scan(&["--dpi", "100"], &home.path("warm.jpg"));
    assert!(warm.status.success(), "{}", text(&warm.stderr));

    let mut victim = home
        .cmd()
        .args(["scan", "--dpi", "600", "--progress", "--output"])
        .arg(home.path("victim.jpg"))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_phase(&mut victim, "warming-up");
    std::thread::sleep(Duration::from_secs(2));
    victim.kill().unwrap();
    let _ = victim.wait();

    let dest = home.path("after.jpg");
    let (out, took) = home.scan(&["--dpi", "300"], &dest);
    assert!(out.status.success(), "scan after a killed one: {}", text(&out.stderr));
    assert_jpeg(&dest, 300);
    assert!(took < Duration::from_secs(90), "recovery took {took:?}");
    assert_no_jobs_left();
}

fn wait_for_phase(child: &mut Child, phase: &str) {
    let stderr = child.stderr.take().unwrap();
    let mut lines = BufReader::new(stderr).lines();
    let want = format!("progress: {phase}");
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match lines.next() {
            Some(Ok(l)) if l == want => {
                // Keep draining so the child never blocks on a full pipe.
                std::thread::spawn(move || for _ in lines {});
                return;
            }
            Some(Ok(_)) => {}
            _ => break,
        }
    }
    panic!("never reached {phase}");
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn two_scans_started_together_both_finish() {
    let home = Home::new("pair");
    let spawn = |name: &str| {
        home.cmd()
            .args(["scan", "--dpi", "100", "--progress", "--output"])
            .arg(home.path(name))
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = spawn("a.jpg");
    let b = spawn("b.jpg");
    let a = a.wait_with_output().unwrap();
    let b = b.wait_with_output().unwrap();
    assert!(a.status.success(), "first: {}", text(&a.stderr));
    assert!(b.status.success(), "second: {}", text(&b.stderr));
    assert_jpeg(&home.path("a.jpg"), 100);
    assert_jpeg(&home.path("b.jpg"), 100);
    assert_no_jobs_left();
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn empty_feeder_says_so_quickly_and_leaves_no_job() {
    let home = Home::new("adf");
    let (out, took) = home.scan(&["--dpi", "100", "--source", "adf"], &home.path("adf.jpg"));
    assert!(!out.status.success(), "ADF scan with an empty feeder succeeded");
    let err = text(&out.stderr).to_ascii_lowercase();
    assert!(
        err.contains("feeder") || err.contains("adf"),
        "error must name the feeder: {err}"
    );
    assert!(took < Duration::from_secs(60), "took {took:?}");
    assert_no_jobs_left();
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn release_with_nothing_to_release_is_a_no_op() {
    let home = Home::new("release");
    let out = home.cmd().arg("release").output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("Cancelled 0"), "{}", text(&out.stdout));
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn image_capture_bridge_scans_through_escl() {
    let home = Home::new("bridge");
    let port = free_port();
    let mut bridge = home
        .cmd()
        .args(["bridge", "--no-advertise", "--bind", "127.0.0.1", "--port"])
        .arg(port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let base = format!("http://127.0.0.1:{port}/eSCL");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(120))
        .build();
    let up = Instant::now();
    while agent.get(&format!("{base}/ScannerCapabilities")).call().is_err() {
        assert!(up.elapsed() < Duration::from_secs(10), "bridge never came up");
        std::thread::sleep(Duration::from_millis(100));
    }
    let settings = r#"<?xml version="1.0" encoding="UTF-8"?>
<scan:ScanSettings xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm">
  <pwg:Version>2.6</pwg:Version>
  <pwg:InputSource>Platen</pwg:InputSource>
  <scan:ColorMode>RGB24</scan:ColorMode>
  <scan:XResolution>100</scan:XResolution>
  <scan:YResolution>100</scan:YResolution>
  <pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat>
</scan:ScanSettings>"#;
    let job = agent
        .post(&format!("{base}/ScanJobs"))
        .set("Content-Type", "text/xml")
        .send_string(settings)
        .expect("ScanJobs");
    assert_eq!(job.status(), 201);
    let location = job.header("Location").expect("Location").to_string();
    let doc = if location.starts_with("http") {
        format!("{}/NextDocument", location.trim_end_matches('/'))
    } else {
        format!("http://127.0.0.1:{port}{}/NextDocument", location.trim_end_matches('/'))
    };
    // Like Image Capture: 503 means the page is not ready yet, ask again.
    let mut bytes = Vec::new();
    let waiting = Instant::now();
    loop {
        match agent.get(&doc).call() {
            Ok(r) => {
                r.into_reader().read_to_end(&mut bytes).unwrap();
                break;
            }
            Err(ureq::Error::Status(503, _)) if waiting.elapsed() < Duration::from_secs(120) => {
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => panic!("NextDocument: {e}"),
        }
    }
    let _ = bridge.kill();
    let _ = bridge.wait();
    assert!(imagefmt::is_jpeg(&bytes), "bridge did not return a JPEG");
    let path = home.path("bridge.jpg");
    std::fs::File::create(&path).unwrap().write_all(&bytes).unwrap();
    assert_jpeg(&path, 100);
    assert_no_jobs_left();
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
#[ignore = "needs a real scanner: HP_M177_LIVE_HOST"]
fn the_window_adds_previews_and_scans_through_its_buttons() {
    // Same click-free path as tests/gui_api.rs, against the real scanner.
    let manifest = env!("CARGO_MANIFEST_DIR");
    let st = Command::new("sh")
        .arg("scripts/build-gui.sh")
        .current_dir(manifest)
        .status()
        .unwrap();
    assert!(st.success(), "swiftc failed");
    let home = Home::new("window");
    let dest = home.path("window.jpg");
    let out = Command::new(Path::new(manifest).join("target/hp-m177-native-gui"))
        .env("HP_M177_HOME", &home.0)
        .env("HP_M177_BIN", env!("CARGO_BIN_EXE_hp-m177"))
        .args(["--button-smoke", "--host", &host(), "--output", dest.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success() && text(&out.stdout).contains("gui-button-smoke-ok"),
        "{}{}",
        text(&out.stderr),
        text(&out.stdout)
    );
    assert!(imagefmt::is_jpeg(&std::fs::read(&dest).unwrap()));
    assert_no_jobs_left();
}
