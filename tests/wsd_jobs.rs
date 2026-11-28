//! WSD job lifecycle against a fake that behaves like the live M177fw:
//! a job exists from the moment CreateScanJob arrives, a pending job blocks
//! every new CreateScanJob (~10 s, then `ServerErrorNotAcceptingJobs`), and
//! only RetrieveImage or CancelJob releases it. Before this was handled, one
//! abandoned job made every later scan time out until the MFP was restarted.

use hp_m177::fake::{FakeDevice, FakeOptions};
use hp_m177::imagefmt;
use hp_m177::model::{ColorMode, DeviceRecord, JobProtocol, OutputFormat, ScanRequest, ScanSource};
use hp_m177::scan;
use hp_m177::transport::UreqTransport;
use std::time::{Duration, Instant};

/// The live device record: SOAP on 8289 (whose CreateScanJob faults on this
/// firmware), so every job really runs on WSD.
fn live_like(opts: FakeOptions) -> (FakeDevice, DeviceRecord) {
    let fake = FakeDevice::start_with(FakeOptions {
        soap_create_fault: true,
        ..opts
    })
    .unwrap();
    let rec = DeviceRecord {
        id: "m177".into(),
        name: "M177fw".into(),
        host: fake.host(),
        job: JobProtocol::Soap { port: fake.port() },
        has_escl_caps: true,
        has_platen: true,
        has_adf: true,
        uuid: None,
    };
    (fake, rec)
}

fn platen(dpi: u32) -> ScanRequest {
    ScanRequest {
        source: ScanSource::Platen,
        color: ColorMode::Color,
        dpi,
        format: OutputFormat::Jpeg,
        output: None,
        region: None,
    }
}

#[test]
fn job_left_behind_by_an_earlier_run_does_not_block_the_next_scan() {
    let (fake, rec) = live_like(FakeOptions {
        // Owner string of builds before per-process owners: always stale.
        pending_wsd_jobs: vec!["hp-m177".into()],
        ..FakeOptions::default()
    });
    let started = Instant::now();
    let out = scan(&UreqTransport::default(), &rec, &platen(300))
        .expect("scan must clear our own stale job instead of timing out");
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "must not sit through the ~10 s blocked CreateScanJob: {:?}",
        started.elapsed()
    );
    assert!(fake.active_wsd_jobs().is_empty(), "no job may be left on the device");
}

#[test]
fn slow_create_while_the_scanner_calibrates_is_waited_for() {
    // Live: switching to 600 dpi or waking from sleep holds CreateScanJob
    // 6–10+ s. Giving up there leaves a pending job that wedges the MFP.
    let (fake, rec) = live_like(FakeOptions {
        wsd_create_delay_ms: 12_000,
        ..FakeOptions::default()
    });
    let out = scan(&UreqTransport::default(), &rec, &platen(600))
        .expect("calibration delay must not be a timeout");
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert!(fake.active_wsd_jobs().is_empty(), "no job may be left on the device");
}

#[test]
fn someone_elses_job_is_never_cancelled() {
    let (fake, rec) = live_like(FakeOptions {
        pending_wsd_jobs: vec!["OFFICE-PC".into()],
        ..FakeOptions::default()
    });
    let err = scan(&UreqTransport::default(), &rec, &platen(300))
        .expect_err("scanner is held by another computer's job");
    let msg = err.to_string().to_ascii_lowercase();
    assert!(msg.contains("busy"), "error must say the scanner is busy: {err}");
    let left = fake.active_wsd_jobs();
    assert_eq!(left.len(), 1, "the other computer's job must survive");
    assert_eq!(left[0].user, "OFFICE-PC");
}

#[test]
fn failed_retrieve_cancels_its_job() {
    let (fake, rec) = live_like(FakeOptions {
        hang_wsd_retrieve: true,
        ..FakeOptions::default()
    });
    let _ = scan(&UreqTransport::default(), &rec, &platen(100));
    assert!(
        fake.active_wsd_jobs().is_empty(),
        "an abandoned retrieve must cancel its job: {:?}",
        fake.active_wsd_jobs()
    );
}

// ---- CLI contract used by the AppKit window --------------------------------

fn hp_m177() -> std::process::Command {
    std::process::Command::new(env!("CARGO_BIN_EXE_hp-m177"))
}

fn home_with(rec: &DeviceRecord) -> std::path::PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let home = std::env::temp_dir().join(format!("hp-m177-wsdjobs-{n}"));
    let mut store = hp_m177::Store::open(&home).unwrap();
    store.upsert(rec.clone()).unwrap();
    home
}

#[test]
fn cli_scan_progress_names_each_phase_in_order() {
    let (_fake, rec) = live_like(FakeOptions::default());
    let home = home_with(&rec);
    let dest = home.join("p.jpg");
    let out = hp_m177()
        .env("HP_M177_HOME", &home)
        .args(["scan", "--progress", "--dpi", "100", "--output", dest.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    let phases: Vec<&str> = err
        .lines()
        .filter_map(|l| l.strip_prefix("progress: "))
        .collect();
    let pos = |p: &str| phases.iter().position(|x| *x == p).unwrap_or_else(|| panic!("missing {p} in {phases:?}"));
    assert!(pos("connecting") < pos("warming-up"));
    assert!(pos("warming-up") < pos("scanning"));
    assert!(pos("scanning") < pos("saving"));
}

#[test]
fn cli_release_cancels_only_our_jobs() {
    let (fake, rec) = live_like(FakeOptions {
        pending_wsd_jobs: vec!["hp-m177".into(), "OFFICE-PC".into()],
        ..FakeOptions::default()
    });
    let home = home_with(&rec);
    let out = hp_m177()
        .env("HP_M177_HOME", &home)
        .arg("release")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let left = fake.active_wsd_jobs();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].user, "OFFICE-PC");
}

// ---- Ownership: only jobs whose creator is gone are ours to cancel ---------

#[test]
fn two_scans_from_one_process_do_not_cancel_each_other() {
    // The eSCL bridge runs one scan() per Image Capture job on its own thread.
    let (fake, rec) = live_like(FakeOptions {
        wsd_create_delay_ms: 1_500,
        ..FakeOptions::default()
    });
    let a = {
        let rec = rec.clone();
        std::thread::spawn(move || scan(&UreqTransport::default(), &rec, &platen(100)))
    };
    let b = {
        let rec = rec.clone();
        std::thread::spawn(move || scan(&UreqTransport::default(), &rec, &platen(100)))
    };
    assert!(a.join().unwrap().is_ok(), "first concurrent scan");
    assert!(b.join().unwrap().is_ok(), "second concurrent scan");
    assert!(fake.active_wsd_jobs().is_empty());
}

#[test]
fn job_of_a_live_hp_m177_process_on_this_mac_is_not_cancelled() {
    let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    let owner = hp_m177::wsd::job_owner_for_pid(other.id());
    let (fake, rec) = live_like(FakeOptions {
        pending_wsd_jobs: vec![owner.clone()],
        ..FakeOptions::default()
    });
    let out = hp_m177()
        .env("HP_M177_HOME", home_with(&rec))
        .arg("release")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(fake.active_wsd_jobs().len(), 1, "a running scan must survive `release`");
    let _ = other.kill();
    let _ = other.wait();
    let out = hp_m177()
        .env("HP_M177_HOME", home_with(&rec))
        .arg("release")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        fake.active_wsd_jobs().is_empty(),
        "once its process is gone the job is ours to clear"
    );
}

#[test]
fn adf_job_is_closed_after_a_successful_scan() {
    // Live: an ADF job keeps the remaining pages until NoImagesAvailable or
    // CancelJob, so other computers stay blocked unless we close it.
    let (fake, rec) = live_like(FakeOptions {
        paper_in_adf: true,
        ..FakeOptions::default()
    });
    let req = ScanRequest {
        source: ScanSource::Adf,
        ..platen(100)
    };
    let out = scan(&UreqTransport::default(), &rec, &req).expect("ADF scan");
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert!(fake.active_wsd_jobs().is_empty(), "{:?}", fake.active_wsd_jobs());
}

#[test]
fn busy_scanner_is_reported_once_not_waited_out_twice() {
    let (_fake, rec) = live_like(FakeOptions {
        pending_wsd_jobs: vec!["OFFICE-PC".into()],
        ..FakeOptions::default()
    });
    let started = Instant::now();
    let err = scan(&UreqTransport::default(), &rec, &platen(300)).unwrap_err();
    assert!(matches!(err, hp_m177::Error::ScannerBusy(_)), "{err}");
    assert!(started.elapsed() < Duration::from_secs(45), "{:?}", started.elapsed());
}
