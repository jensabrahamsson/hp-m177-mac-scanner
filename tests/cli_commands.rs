//! Every `hp-m177` subcommand a user types, run as the shipped binary
//! against the fake device: help, add/list/probe, scan with each option,
//! `--progress`, `release`, `bridge`, and the error messages for bad input.
//! `discover` lives in `tests/cli.rs`; `add-printer` changes CUPS and is
//! never run.

use hp_m177::fake::{FakeDevice, FakeOptions};
use hp_m177::imagefmt;
use hp_m177::model::{ColorMode, ScanSource};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A private user: config dir and `$HOME` (for `~/Documents`) in a temp dir.
struct User {
    root: PathBuf,
}

impl User {
    fn new(label: &str) -> Self {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("hp-m177-cmd-{label}-{n}"));
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn config(&self) -> PathBuf {
        self.root.join("config")
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_hp-m177"));
        c.env("HP_M177_HOME", self.config())
            .env("HOME", self.home())
            .env_remove("HP_M177_TRACE")
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().expect("spawn hp-m177")
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "hp-m177 {args:?} failed: {}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Run, expect exit 1, and return stderr.
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(
            out.status.code(),
            Some(1),
            "hp-m177 {args:?} should fail: {}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(err.starts_with("hp-m177: "), "errors carry the program name: {err}");
        err
    }

    fn add(&self, fake: &FakeDevice) -> String {
        let port = fake.port().to_string();
        self.ok(&["add", &fake.host(), "--soap-port", &port, "--escl-port", &port])
    }
}

fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
fn help_and_version_go_to_stdout_and_succeed() {
    let u = User::new("help");
    let help = u.ok(&["--help"]);
    for sub in ["discover", "add", "list", "scan", "release", "probe", "add-printer", "bridge"] {
        assert!(help.contains(sub), "--help must list `{sub}`:\n{help}");
    }
    assert!(!help.starts_with("hp-m177: "), "help is not an error: {help}");
    assert_eq!(u.ok(&["help"]), help, "`help` and `--help` agree");

    let version = u.ok(&["--version"]);
    assert_eq!(version.trim(), format!("hp-m177 {}", env!("CARGO_PKG_VERSION")));

    let scan_help = u.ok(&["scan", "--help"]);
    for flag in ["--source", "--color", "--dpi", "--format", "--output", "--device", "--region", "--progress"] {
        assert!(scan_help.contains(flag), "scan --help must list {flag}:\n{scan_help}");
    }
    assert!(!u.config().join("devices.json").exists(), "help writes nothing");
}

#[test]
fn bad_arguments_fail_with_clap_messages() {
    let u = User::new("badargs");
    let err = u.fails(&[]);
    assert!(err.contains("Usage: hp-m177 <COMMAND>"), "{err}");
    let err = u.fails(&["frobnicate"]);
    assert!(err.contains("unrecognized subcommand 'frobnicate'"), "{err}");
    let err = u.fails(&["scan", "--dpi", "abc"]);
    assert!(err.contains("invalid value 'abc' for '--dpi <DPI>'"), "{err}");
    let err = u.fails(&["add"]);
    assert!(err.contains("<HOST>"), "{err}");
    let err = u.fails(&["add", "h", "--soap-port", "70000"]);
    assert!(err.contains("70000"), "{err}");
    let err = u.fails(&["scan", "--bogus"]);
    assert!(err.contains("unexpected argument '--bogus'"), "{err}");
}

#[test]
fn list_add_and_scan_by_device() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("list");
    assert_eq!(u.ok(&["list"]), "(no scanners; run hp-m177 add <ip>)\n");

    let added = u.add(&fake);
    assert!(
        added.starts_with("Added scanner 127.0.0.1 (HP Color LaserJet Pro MFP M177fw) at 127.0.0.1 via Soap"),
        "{added}"
    );
    // Adding the same host again replaces it rather than duplicating.
    u.add(&fake);
    let listed = u.ok(&["list"]);
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 1, "{listed}");
    let cols: Vec<&str> = lines[0].split('\t').collect();
    assert_eq!(cols[0], "127.0.0.1");
    assert!(cols[1].contains("M177fw"), "{listed}");
    assert_eq!(cols[2], "127.0.0.1");
    assert!(cols[3].starts_with("Soap"), "{listed}");

    let dest = u.root.join("by-id.jpg");
    let out = u.ok(&["scan", "--device", "127.0.0.1", "-o", dest.to_str().unwrap()]);
    assert!(out.contains("platen color 300dpi"), "{out}");
    assert!(imagefmt::is_jpeg(&std::fs::read(&dest).unwrap()));
}

#[test]
fn scan_without_a_saved_scanner_explains_what_to_do() {
    let u = User::new("nodev");
    let err = u.fails(&["scan"]);
    assert!(err.contains("no scanners added yet; run `hp-m177 add <host>`"), "{err}");
    let err = u.fails(&["scan", "--device", "office"]);
    assert!(
        err.contains("device 'office' is not in the local device list"),
        "{err}"
    );
    let err = u.fails(&["release"]);
    assert!(err.contains("no scanners added yet"), "{err}");
    let err = u.fails(&["release", "--device", "office"]);
    assert!(err.contains("'office'"), "{err}");
}

#[test]
fn scan_rejects_bad_options_before_touching_the_device() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("badopts");
    u.add(&fake);
    let jobs_before = fake.last_create_job_xml();
    let cases: &[(&[&str], &str)] = &[
        (&["scan", "--source", "tray"], "unknown source 'tray' (use platen or adf)"),
        (&["scan", "--color", "sepia"], "unknown color mode 'sepia' (use color, gray, or lineart)"),
        (&["scan", "--format", "png"], "unknown format 'png' (use jpeg, pdf, or tiff)"),
        (&["scan", "--region", "1,2,3"], "region must be x,y,width,height in 1/1000 inch"),
        (&["scan", "--region", "a,b,c,d"], "region values must be integers"),
        (&["scan", "--region", "0,0,0,10"], "region width and height must be > 0"),
        (&["scan", "--dpi", "0"], "resolution 0 dpi is out of range"),
        (&["scan", "--dpi", "2400"], "resolution 2400 dpi is out of range"),
    ];
    for (args, want) in cases {
        let err = u.fails(args);
        assert!(err.contains("invalid scan request"), "{args:?}: {err}");
        assert!(err.contains(want), "{args:?}: {err}");
    }
    assert_eq!(fake.last_create_job_xml(), jobs_before, "no job was sent");
}

#[test]
fn scan_formats_colors_and_sources_reach_the_device() {
    let fake = FakeDevice::start_with(FakeOptions {
        adf_pages: 10,
        ..FakeOptions::default()
    })
    .unwrap();
    let u = User::new("matrix");
    u.add(&fake);
    let cases = [
        ("platen", "lineart", "150", "jpeg", "a.jpg"),
        ("adf", "color", "300", "tiff", "b.tiff"),
        ("flatbed", "grey", "600", "tif", "c.tif"),
        ("feeder", "rgb", "75", "application/pdf", "d.pdf"),
    ];
    for (source, color, dpi, format, file) in cases {
        let dest = u.root.join("out").join(file);
        let out = u.ok(&[
            "scan", "--source", source, "--color", color, "--dpi", dpi, "--format", format,
            "--output", dest.to_str().unwrap(),
        ]);
        let bytes = std::fs::read(&dest).expect("scan output");
        let want_source = ScanSource::parse(source).unwrap();
        let want_color = ColorMode::parse(color).unwrap();
        assert_eq!(
            out,
            format!(
                "Wrote {} ({} bytes, {want_source} {want_color} {dpi}dpi)\n",
                dest.display(),
                bytes.len()
            )
        );
        match file.rsplit('.').next().unwrap() {
            "jpg" => assert!(imagefmt::is_jpeg(&bytes), "{file}"),
            "pdf" => assert!(imagefmt::is_pdf(&bytes), "{file}"),
            _ => assert!(imagefmt::is_tiff(&bytes), "{file}"),
        }
        let ticket = fake.last_ticket().expect("SOAP CreateScanJob");
        assert_eq!(ticket.source, want_source, "{file}");
        assert_eq!(ticket.color, want_color, "{file}");
        assert_eq!(ticket.dpi.to_string(), dpi, "{file}");
    }
}

#[test]
fn scan_region_is_sent_in_thousandths_of_an_inch() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("region");
    u.add(&fake);
    let dest = u.root.join("crop.jpg");
    u.ok(&["scan", "--region", "100,200,4000,5000", "-o", dest.to_str().unwrap()]);
    let ticket = fake.last_ticket().unwrap();
    let region = ticket.region.expect("region in the ticket");
    assert_eq!((region.x, region.y, region.width, region.height), (100, 200, 4000, 5000));
}

#[test]
fn scan_without_output_saves_to_documents() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("docs");
    u.add(&fake);
    let out = u.ok(&["scan", "--format", "pdf"]);
    let docs = u.home().join("Documents");
    let written: Vec<PathBuf> = std::fs::read_dir(&docs)
        .expect("~/Documents created")
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(written.len(), 1, "{written:?}");
    let name = written[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("scan-") && name.ends_with(".pdf"), "{name}");
    assert!(out.contains(&written[0].display().to_string()), "{out}");
    assert!(imagefmt::is_pdf(&std::fs::read(&written[0]).unwrap()));
}

#[test]
fn scan_progress_reports_phases_on_stderr_only() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("progress");
    u.add(&fake);
    let dest = u.root.join("p.jpg");
    let out = u.run(&["scan", "--progress", "-o", dest.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let phases: Vec<&str> = stderr
        .lines()
        .filter_map(|l| l.strip_prefix("progress: "))
        .collect();
    assert_eq!(phases.first(), Some(&"connecting"), "{stderr}");
    assert_eq!(phases.last(), Some(&"saving"), "{stderr}");
    assert!(phases.contains(&"scanning"), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("progress:"), "stdout stays machine-readable: {stdout}");
    assert!(stdout.starts_with("Wrote "), "{stdout}");

    // Without --progress, stderr stays quiet.
    let quiet = u.run(&["scan", "-o", dest.to_str().unwrap()]);
    assert!(quiet.status.success());
    assert!(!String::from_utf8_lossy(&quiet.stderr).contains("progress:"));
}

#[test]
fn scan_to_an_unwritable_path_names_the_path() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("unwritable");
    u.add(&fake);
    let blocker = u.root.join("file");
    std::fs::write(&blocker, b"x").unwrap();
    let dest = blocker.join("sub").join("scan.jpg");
    let err = u.fails(&["scan", "-o", dest.to_str().unwrap()]);
    assert!(err.contains(&format!("could not write {}", dest.display())), "{err}");
}

#[test]
fn release_cancels_only_our_abandoned_jobs() {
    let fake = FakeDevice::start_with(FakeOptions {
        pending_wsd_jobs: vec!["hp-m177".into(), "OFFICE-PC".into()],
        ..FakeOptions::default()
    })
    .unwrap();
    let u = User::new("release");
    u.add(&fake);
    let out = u.ok(&["release"]);
    assert_eq!(out, "Cancelled 1 abandoned hp-m177 job(s) on 127.0.0.1\n");
    let left: Vec<String> = fake.active_wsd_jobs().into_iter().map(|j| j.user).collect();
    assert_eq!(left, ["OFFICE-PC"], "another computer's job is never cancelled");
    let again = u.ok(&["release", "--device", "127.0.0.1"]);
    assert_eq!(again, "Cancelled 0 abandoned hp-m177 job(s) on 127.0.0.1\n");
}

#[test]
fn probe_prints_what_it_found_without_saving() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("probe");
    let port = fake.port().to_string();
    let out = u.ok(&["probe", &fake.host(), "--soap-port", &port, "--escl-port", &port]);
    let want_prefix = format!(
        "host: 127.0.0.1\nname: HP Color LaserJet Pro MFP M177fw\nescl_caps: true\nescl_jobs: false\nsoap: true\npreferred: Some(Soap {{ port: {port} }})\nsoap.details: platen=true adf=true colors="
    );
    assert!(out.starts_with(&want_prefix), "{out}");
    assert!(out.contains("state=Idle"), "{out}");
    // host:port form sets the SOAP port.
    let out2 = u.ok(&["probe", &format!("http://{}:{port}/", fake.host()), "--escl-port", &port]);
    assert_eq!(out2, out);
    assert_eq!(u.ok(&["list"]), "(no scanners; run hp-m177 add <ip>)\n");

    // Nothing listening: a report, not a crash.
    let dead = closed_port().to_string();
    let out = u.ok(&["probe", "127.0.0.1", "--soap-port", &dead, "--escl-port", &dead]);
    assert!(out.contains("soap: false\npreferred: None\n"), "{out}");
    assert!(!out.contains("soap.details"), "{out}");
}

#[test]
fn add_unreachable_host_fails_and_saves_nothing() {
    let u = User::new("adddead");
    let dead = closed_port().to_string();
    let err = u.fails(&["add", &format!("127.0.0.1:{dead}"), "--escl-port", &dead]);
    assert!(
        err.contains("no usable scan protocol on 127.0.0.1"),
        "{err}"
    );
    assert_eq!(u.ok(&["list"]), "(no scanners; run hp-m177 add <ip>)\n");
}

#[test]
fn corrupt_device_store_is_reported() {
    let u = User::new("corrupt");
    std::fs::create_dir_all(u.config()).unwrap();
    std::fs::write(u.config().join("devices.json"), "{oops").unwrap();
    let err = u.fails(&["list"]);
    assert!(err.contains("line 1"), "serde position in the message: {err}");
}

#[test]
fn config_dir_defaults_under_home_application_support() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("appsupport");
    let port = fake.port().to_string();
    let out = u
        .cmd()
        .env_remove("HP_M177_HOME")
        .args(["add", &fake.host(), "--soap-port", &port, "--escl-port", &port])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let file = u.home().join("Library/Application Support/hp-m177/devices.json");
    assert!(file.is_file(), "devices.json under ~/Library/Application Support");

    // Without HOME either, a dot-directory in the working directory is used.
    let cwd = u.root.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let out = u
        .cmd()
        .env_remove("HP_M177_HOME")
        .env_remove("HOME")
        .current_dir(&cwd)
        .args(["add", &fake.host(), "--soap-port", &port, "--escl-port", &port])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(cwd.join(".hp-m177/devices.json").is_file());
}

/// Start `hp-m177 bridge` (or the `hp-m177-bridge` binary) and wait for its
/// first `want_lines` stdout lines (the first is "eSCL listening on ...");
/// returns the child, the printed origin, and those lines.
fn start_bridge(mut cmd: Command, want_lines: usize) -> (std::process::Child, String, Vec<String>) {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bridge");
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap_or_default()).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut lines = Vec::new();
    while Instant::now() < deadline {
        if let Ok(line) = rx.recv_timeout(Duration::from_millis(100)) {
            lines.push(line.clone());
            if lines.len() >= want_lines {
                break;
            }
        }
    }
    let first = lines.first().cloned().unwrap_or_default();
    let origin = first
        .strip_prefix("eSCL listening on ")
        .and_then(|s| s.strip_suffix("/eSCL/ScannerCapabilities"))
        .unwrap_or_else(|| panic!("no listening line: {lines:?}"))
        .to_string();
    (child, origin, lines)
}

fn get(url: &str) -> (u16, Vec<u8>) {
    use hp_m177::transport::{Transport, UreqTransport};
    match UreqTransport::new(Duration::from_secs(30)).get(url) {
        Ok(r) => (r.status, r.body),
        Err(hp_m177::Error::Http { status, detail, .. }) => (status, detail.into_bytes()),
        Err(e) => panic!("{url}: {e}"),
    }
}

/// POST ScanSettings the way Image Capture does and fetch the page.
fn scan_through(origin: &str, req: &hp_m177::ScanRequest) -> Vec<u8> {
    use hp_m177::transport::{Transport, UreqTransport};
    let t = UreqTransport::new(Duration::from_secs(30));
    let settings = hp_m177::escl::scan_settings_xml(req);
    let created = t
        .post(&format!("{origin}/eSCL/ScanJobs"), settings.as_bytes(), "text/xml")
        .expect("ScanJobs");
    assert_eq!(created.status, 201);
    let loc = created.header("Location").expect("Location").to_string();
    let next = format!("{origin}{loc}/NextDocument");
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let (status, body) = get(&next);
        if status == 200 {
            return body;
        }
        assert_eq!(status, 503, "{}", String::from_utf8_lossy(&body));
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("NextDocument never became ready");
}

fn stop(mut child: std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn cli_bridge_serves_escl_for_the_saved_scanner() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("clibridge");
    u.add(&fake);
    let mut cmd = u.cmd();
    cmd.args(["bridge", "--no-advertise", "--bind", "127.0.0.1:0"]);
    let (child, origin, lines) = start_bridge(cmd, 2);
    assert!(origin.starts_with("http://127.0.0.1:"), "{origin}");
    assert_eq!(lines.get(1).map(String::as_str), Some("Press Ctrl+C to stop."), "{lines:?}");
    let (status, caps) = get(&format!("{origin}/eSCL/ScannerCapabilities"));
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&caps).contains("M177fw"));
    let page = scan_through(
        &origin,
        &hp_m177::ScanRequest {
            source: ScanSource::Adf,
            color: ColorMode::Gray,
            format: hp_m177::OutputFormat::Pdf,
            ..Default::default()
        },
    );
    assert!(imagefmt::is_pdf(&page));
    let ticket = fake.last_ticket().unwrap();
    assert_eq!((ticket.source, ticket.color), (ScanSource::Adf, ColorMode::Gray));
    stop(child);
}

#[test]
fn cli_bridge_without_scanner_still_answers_and_refuses_jobs() {
    let u = User::new("clibridge-empty");
    let mut cmd = u.cmd();
    cmd.args(["bridge", "--no-advertise", "--bind", "127.0.0.1:0"]);
    let (child, origin, _) = start_bridge(cmd, 2);
    let (status, caps) = get(&format!("{origin}/eSCL/ScannerCapabilities"));
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&caps).contains(hp_m177::PRODUCT_NAME));
    use hp_m177::transport::{Transport, UreqTransport};
    let err = UreqTransport::default()
        .post(&format!("{origin}/eSCL/ScanJobs"), b"<x/>", "text/xml")
        .unwrap_err();
    assert!(
        matches!(&err, hp_m177::Error::Http { status: 503, detail, .. } if detail.contains("hp-m177 add")),
        "{err}"
    );
    stop(child);
}

#[test]
fn cli_bridge_reports_a_port_in_use() {
    let u = User::new("clibridge-busy");
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap().to_string();
    let err = u.fails(&["bridge", "--no-advertise", "--bind", &addr]);
    assert!(err.contains("I/O error"), "{err}");
    let err = u.fails(&["bridge", "--no-advertise", "--bind", "not-an-address"]);
    assert!(err.contains("I/O error"), "{err}");
}

fn bridge_bin(u: &User) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_hp-m177-bridge"));
    c.env("HP_M177_HOME", u.config())
        .env("HOME", u.home())
        .stdin(Stdio::null());
    c
}

#[test]
fn bridge_binary_scans_like_image_capture() {
    let fake = FakeDevice::start_with(FakeOptions {
        paper_in_adf: true,
        ..FakeOptions::default()
    })
    .unwrap();
    let u = User::new("bridgebin");
    u.add(&fake);
    let mut cmd = bridge_bin(&u);
    cmd.args(["--no-advertise", "--bind", "127.0.0.1:0"]);
    let (child, origin, _) = start_bridge(cmd, 1);
    let (status, st) = get(&format!("{origin}/eSCL/ScannerStatus"));
    assert_eq!(status, 200);
    let st = String::from_utf8_lossy(&st);
    assert!(st.contains("ScannerAdfLoaded"), "startup ADF probe reached the fake: {st}");
    let page = scan_through(&origin, &hp_m177::ScanRequest::default());
    assert!(imagefmt::is_jpeg(&page));
    assert_eq!(fake.last_ticket().unwrap().source, ScanSource::Platen);
    stop(child);
}

#[test]
fn bridge_binary_reports_startup_errors() {
    let u = User::new("bridgebin-err");
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = held.local_addr().unwrap().to_string();
    let out = bridge_bin(&u)
        .args(["--no-advertise", "--bind", &addr])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("hp-m177-bridge: I/O error"), "{err}");

    std::fs::create_dir_all(u.config()).unwrap();
    std::fs::write(u.config().join("devices.json"), "not json").unwrap();
    let out = bridge_bin(&u)
        .args(["--no-advertise", "--bind", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("hp-m177-bridge: "));

    let out = bridge_bin(&u).arg("--port").arg("nope").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "clap usage error");
}

#[test]
fn discover_with_zero_timeout_reports_nothing_seen() {
    // A zero deadline starts no dns-sd browse at all.
    let u = User::new("discover0");
    assert_eq!(
        u.ok(&["discover", "--timeout", "0"]),
        "No IPP/scanner advertisements seen in 0s.\n"
    );
}

#[test]
fn add_printer_without_a_saved_scanner_fails_before_cups() {
    // Fails on the empty device store; lpstat/lpadmin are never reached.
    let u = User::new("addprinter");
    let err = u.fails(&["add-printer"]);
    assert!(err.contains("no scanners added yet"), "{err}");
}
