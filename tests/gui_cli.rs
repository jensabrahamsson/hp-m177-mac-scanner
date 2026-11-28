//! `hp-m177-gui` modes that need no window: the add/scan/list API verbs,
//! `--smoke`, `--headless`, the `exec` fallback parser, and the text
//! fallback UI used when the AppKit helper is not installed.
//!
//! The fallback paths run only when no AppKit helper can be found, which
//! the tests check first (HOME points at a temp dir, so only the binary's
//! own directory and /Applications are searched). That guard keeps these
//! tests from ever opening a window.

use hp_m177::fake::FakeDevice;
use hp_m177::imagefmt;
use hp_m177::model::{ColorMode, ScanSource};
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const GUI: &str = env!("CARGO_BIN_EXE_hp-m177-gui");

struct User {
    root: PathBuf,
}

impl User {
    fn new(label: &str) -> Self {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("hp-m177-guicli-{label}-{n}"));
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(GUI);
        c.env("HP_M177_HOME", self.root.join("config"))
            .env("HOME", self.home())
            .env_remove("HP_M177_NATIVE_GUI")
            .env_remove("HP_M177_FAKE")
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().expect("spawn hp-m177-gui")
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "hp-m177-gui {args:?}: {}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(
            out.status.code(),
            Some(1),
            "hp-m177-gui {args:?} should fail: {}{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    }
}

fn host_of(fake: &FakeDevice) -> String {
    format!("{}:{}", fake.host(), fake.port())
}

fn dead_host() -> String {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    format!("127.0.0.1:{port}")
}

/// Every place `hp-m177-gui` looks for the AppKit helper when HOME is a temp dir.
fn native_helper_reachable() -> bool {
    let beside = Path::new(GUI).parent().unwrap().join("hp-m177-native-gui");
    [
        beside,
        PathBuf::from("/Applications/HP Color LaserJet Pro MFP M177fw Scanner.app/Contents/MacOS/HP-M177-Scan"),
        PathBuf::from("/Applications/HP M177 Scanner.app/Contents/MacOS/HP-M177-Scan"),
    ]
    .iter()
    .any(|p| p.exists())
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|r| r.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default()
}

#[test]
fn api_list_add_scan_and_errors() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("api");
    assert_eq!(u.ok(&["list"]), "(no scanners)\n");
    let err = u.fails(&["scan"]);
    assert!(err.starts_with("hp-m177-gui: no scanners added yet"), "{err}");

    let added = u.ok(&["add", &host_of(&fake)]);
    assert!(added.starts_with("gui-api added 127.0.0.1 via Soap"), "{added}");
    let listed = u.ok(&["list"]);
    assert!(listed.starts_with("127.0.0.1\t127.0.0.1\tSoap"), "{listed}");

    let tiff = u.root.join("crop.tiff");
    let out = u.ok(&[
        "scan", "--source", "adf", "--color", "lineart", "--dpi", "150", "--format", "tiff",
        "--region", "0,0,1000,1000", "-o", tiff.to_str().unwrap(),
    ]);
    assert!(out.contains("adf lineart 150dpi"), "{out}");
    assert!(imagefmt::is_tiff(&std::fs::read(&tiff).unwrap()));
    let ticket = fake.last_ticket().unwrap();
    assert_eq!((ticket.source, ticket.color, ticket.dpi), (ScanSource::Adf, ColorMode::Lineart, 150));
    assert_eq!(ticket.region.map(|r| r.width), Some(1000));

    // No --output: the window's default, ~/Documents/scan-<time>.jpg.
    let out = u.ok(&["scan"]);
    let docs = files_in(&u.home().join("Documents"));
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert!(out.contains(&docs[0].display().to_string()), "{out}");
    assert!(imagefmt::is_jpeg(&std::fs::read(&docs[0]).unwrap()));

    for (args, want) in [
        (&["scan", "--source", "tray"][..], "unknown source 'tray'"),
        (&["scan", "--color", "sepia"][..], "unknown color mode 'sepia'"),
        (&["scan", "--format", "gif"][..], "unknown format 'gif'"),
        (&["scan", "--region", "1"][..], "region must be x,y,width,height"),
    ] {
        let err = u.fails(args);
        assert!(err.contains(want), "{args:?}: {err}");
    }
    let err = u.fails(&["add", &dead_host()]);
    assert!(err.contains("no usable scan protocol on 127.0.0.1"), "{err}");
}

#[test]
fn smoke_and_headless_modes() {
    let fake = FakeDevice::start().unwrap();
    let u = User::new("smoke");
    let dest = u.root.join("env-smoke.jpg");
    let out = u
        .cmd()
        .env("HP_M177_FAKE", host_of(&fake))
        .args(["--smoke", "--output", dest.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("gui-smoke-ok {}\n", dest.display())
    );
    assert!(imagefmt::is_jpeg(&std::fs::read(&dest).unwrap()));

    // Default output is gui-smoke.jpg in the working directory.
    let cwd = u.root.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let out = u
        .cmd()
        .current_dir(&cwd)
        .args(["--smoke", "--host", &host_of(&fake)])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(imagefmt::is_jpeg(&std::fs::read(cwd.join("gui-smoke.jpg")).unwrap()));

    let err = u.fails(&["--smoke", "--host", &dead_host()]);
    assert!(err.starts_with("hp-m177-gui smoke: no usable scan protocol"), "{err}");

    let out = u.run(&["--smoke"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("needs --host or HP_M177_FAKE"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert_eq!(u.ok(&["--headless"]), "hp-m177-gui headless ready\n");
}

#[test]
fn exec_falls_back_to_the_rust_api_without_the_appkit_helper() {
    if native_helper_reachable() {
        eprintln!("skipping: an AppKit helper is installed where hp-m177-gui looks");
        return;
    }
    let fake = FakeDevice::start().unwrap();
    let u = User::new("exec");
    let err = u.fails(&["exec", "add"]);
    assert!(err.contains("exec add needs --host"), "{err}");
    let err = u.fails(&["exec", "preview"]);
    assert!(err.contains("unknown exec verb 'preview' (use add|scan|list)"), "{err}");

    let out = u.ok(&["exec", "add", "--ignored-flag", "--host", &host_of(&fake)]);
    assert!(out.starts_with("gui-api added 127.0.0.1"), "{out}");
    assert!(u.ok(&["exec", "list"]).starts_with("127.0.0.1\t"));

    let pdf = u.root.join("exec.pdf");
    let out = u.ok(&[
        "exec", "scan", "--source", "adf", "--color", "gray", "--dpi", "not-a-number",
        "--format", "pdf", "--region", "0,0,2000,2000", "--output", pdf.to_str().unwrap(),
    ]);
    assert!(out.contains("adf gray 300dpi"), "unparsable --dpi falls back to 300: {out}");
    assert!(imagefmt::is_pdf(&std::fs::read(&pdf).unwrap()));
    let ticket = fake.last_ticket().unwrap();
    assert_eq!((ticket.source, ticket.color), (ScanSource::Adf, ColorMode::Gray));
    assert_eq!(ticket.region.map(|r| r.height), Some(2000));

    let err = u.fails(&["--layout-check"]);
    assert!(err.contains("native AppKit helper not found"), "{err}");
}

fn interactive(u: &User, args: &[&str], script: &str) -> String {
    let mut child = u
        .cmd()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn text_fallback_ui_adds_lists_and_scans() {
    if native_helper_reachable() {
        eprintln!("skipping: an AppKit helper is installed where hp-m177-gui looks");
        return;
    }
    let fake = FakeDevice::start().unwrap();
    let u = User::new("fallback");
    let script = format!(
        "scan\nadd {}\nlist\n\nscan\nhelp\nadd {}\nquit\nlist\n",
        host_of(&fake),
        dead_host()
    );
    let out = interactive(&u, &[], &script);
    assert!(out.starts_with(hp_m177::APP_DISPLAY_NAME), "{out}");
    assert!(out.contains("error: no scanners added yet"), "scan before add: {out}");
    assert!(out.contains("Added 127.0.0.1 via Soap"), "{out}");
    assert!(out.contains("  127.0.0.1 127.0.0.1\n"), "{out}");
    assert!(out.contains("unknown command"), "{out}");
    assert!(out.contains("error: no usable scan protocol"), "{out}");
    let docs = files_in(&u.home().join("Documents"));
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert!(out.contains(&format!("Wrote {}", docs[0].display())), "{out}");
    let listed = out.matches("  127.0.0.1 127.0.0.1").count();
    assert_eq!(listed, 1, "nothing runs after quit: {out}");

    // --host pre-adds; end of input also exits.
    let u2 = User::new("fallback-host");
    let out = interactive(&u2, &["--host", &host_of(&fake)], "list\n");
    assert!(out.contains("Added 127.0.0.1\n"), "{out}");
    assert!(out.contains("  127.0.0.1 127.0.0.1\n"), "{out}");
    let out = interactive(&u2, &["--host", &dead_host()], "exit\n");
    assert!(out.contains("add failed: no usable scan protocol"), "{out}");
}

/// Shell script standing in for the external AppKit helper: prints what it
/// was given and exits 3, so forwarding and exit codes are observable.
fn stand_in_helper(u: &User) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = u.root.join("stand-in-native-gui.sh");
    std::fs::write(
        &p,
        "#!/bin/sh\necho \"args:$*\"\necho \"bin:$HP_M177_BIN\"\nexit 3\n",
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[test]
fn native_helper_gets_forwarded_args_bin_path_and_exit_code() {
    let u = User::new("forward");
    let helper = stand_in_helper(&u);
    let hp = Path::new(GUI).parent().unwrap().join("hp-m177");
    let run = |args: &[&str]| {
        let out = u
            .cmd()
            .env("HP_M177_NATIVE_GUI", &helper)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "helper exit code is passed through");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let bin_line = format!("bin:{}\n", hp.display());
    assert_eq!(
        run(&["exec", "scan", "--dpi", "600"]),
        format!("args:--exec scan --dpi 600\n{bin_line}")
    );
    assert_eq!(run(&["--layout-check"]), format!("args:--layout-check\n{bin_line}"));
    // No flags: the window app itself is launched (here, the stand-in).
    assert_eq!(run(&[]), format!("args:\n{bin_line}"));

    // A missing override is skipped, not an error by itself.
    if !native_helper_reachable() {
        let out = u
            .cmd()
            .env("HP_M177_NATIVE_GUI", u.root.join("missing"))
            .arg("--layout-check")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("native AppKit helper not found"));
    }
}
