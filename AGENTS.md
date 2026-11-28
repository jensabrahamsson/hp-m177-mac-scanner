# Contributor notes

Guidance for humans and coding agents working in this repository.

## What this is

A scanner-first Mac client for LAN MFPs (eSCL jobs, HP SOAP/DIME, or WSD
`dib`). Validated on the HP Color LaserJet Pro MFP M177fw. Printing stays on
the existing AirPrint/CUPS queue. See `REQUIREMENTS.md` for the product
contract and `docs/PROTOCOL.md` for on-the-wire behavior.

## Toolchain

- Rust **1.82** or newer (`edition = "2021"`). Always build with `--locked`.
- Newer crates.io releases of clap / icu / getrandom need edition 2024
  (Cargo 1.85+). Versions are pinned in `Cargo.toml` so 1.82 still works.
- Native GUI: `swiftc` (Xcode command-line tools) and AppKit. Do not introduce
  SwiftUI, browser UIs, or extra GUI crates.

```bash
cargo test --locked
cargo install --path . --locked
./scripts/install-gui.sh
```

`rust-toolchain.toml` pins **1.82.0**. CI (`.github/workflows/test.yml`) runs
`cargo test --locked`. Before merging a change to the scan path, also run
the live suite against a real scanner:
`HP_M177_LIVE_HOST=<ip> cargo test --locked --test live -- --ignored --test-threads=1`. The AppKit helper needs **swiftc** and **macOS 12+**.

Installs CLI tools to `~/.cargo/bin` and the app bundle to
`~/Applications/HP Color LaserJet Pro MFP M177fw Scanner.app`.

## Layout

| Path | Role |
| --- | --- |
| `src/scan.rs` | Single scan entry used by CLI, GUI, and the eSCL facade |
| `src/soap.rs` / `src/dime.rs` | HP SOAP on TCP 8289 + DIME JPEG |
| `src/wsd.rs` | Microsoft WSD Scan on TCP 3911 (`dib` / BMP) |
| `src/escl.rs` / `src/facade.rs` | Local AirScan surface |
| `src/fake.rs` | Protocol-accurate SOAP/DIME + WSD `/scanner` stand-in for tests |
| `gui/HP-M177-Scan.swift` | AppKit window (`ChromeButton` subviews; NSButton cells do not paint; semantic colors for light/dark). Top bar: Preview, **Scan All**, primary **Scan**; left column: scanner address and Source/Color/Resolution/Format dropdowns. Live status from `scan --progress` (phase in plain words, elapsed seconds, progress bar, blinking wait status); **Cancel** terminates the scan and runs `hp-m177 release`; Show in Finder / Open after a scan; Ready / Preview-ready copy. Hideable log; red error status in plain words; empty-preview scanner art; **Add Scanner to macOS** starts `hp-m177-bridge`. About/Help/Quit. Click-free: `--exec`, `--layout-check`, `--button-smoke` |
| `tests/` | Integration tests that launch shipped binaries |

## Rules of change

- Keep add/scan on **one** `scan()` / `add_by_address` path. Do not fork a
  second protocol stack for the GUI.
- Do not replace or reset an existing CUPS/AirPrint queue.
- Tests must drive shipped code. Do not hard-code expected image bytes, mock
  the unit under test, or reimplement the decoder inside the test.
- English only in docs, comments, and user-visible strings.
- No personal names, emails, machine-specific home paths, or private notes
  in files that are committed.
- Prefer a short timeout on HP SOAP (TCP 8289), then fall back to WSD 3911.
  gSOAP Error 13 is `SOAP_NO_METHOD` and Error 4 is `SOAP_TYPE`: neither
  means "busy", so neither is retried.
- WSD tickets use the WSD color spellings and a supported resolution
  (`wsd::resolution_for`); see `docs/PROTOCOL.md`.
- Never leave a WSD job on the device. The MFP keeps a job from the moment
  CreateScanJob arrives (even if the client gave up waiting) until
  RetrieveImage or CancelJob, and refuses every new job meanwhile. Do not
  shorten the WSD CreateScanJob timeout below the calibration time.

## Useful environment variables

| Variable | Meaning |
| --- | --- |
| `HP_M177_HOME` | Directory for `devices.json` (tests set this) |
| `HP_M177_BIN` | `hp-m177` path used by the AppKit helper |
| `HP_M177_BRIDGE` | `hp-m177-bridge` path used by Add Scanner to macOS |
| `HP_M177_NATIVE_GUI` | Override for the compiled Swift binary |
| `HP_M177_FAKE` | Host for `hp-m177-gui --smoke` |
| `HP_M177_TRACE` | `1`: log every HTTP call (time, action, outcome) to stderr; `2`: full error bodies |

Do not point Cargo, Rustup, or the user home at a scratch directory.

## Protocol reminders

- Live firmware: `GET /eSCL/ScannerCapabilities` is 200; `POST /eSCL/ScanJobs`
  is 404. SOAP 8289 is tried first (CreateScanJob 8s, GetJobInfo deadline
  20s, RetrieveImage 20s), but on this firmware its CreateScanJob faults
  (Error 4 / Error 13), so real jobs run on WSD
  `POST http://<host>:3911/scanner` with format `dib` (BMP via MTOM/XOP).
  WSD CreateScanJob is answered only after warm-up / calibration (live 6–10+
  s on a resolution change), so it waits up to 60 s; RetrieveImage scales
  with dpi (60 s to 300 dpi, 180 s at 600). See `docs/PROTOCOL.md`.
- SOAP CreateScanJob tag layout must match this firmware (see `src/soap.rs`).
  A wrong wrapper returns gSOAP Error 4.
- On macOS, advertise `_uscan._tcp` with `dns-sd -R` so `dns-sd -B` can see it.
