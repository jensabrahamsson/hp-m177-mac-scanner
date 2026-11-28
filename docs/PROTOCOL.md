# Live M177fw protocol notes

Recorded on 2026-08-18 against `DEV26BA77.local` (`192.168.50.14`),
AirPrint UUID `8adb6a9a-f28e-31fc-15de-50e0c4efdd92`.

## What is already working

- **Print:** `_ipp._tcp` → `DEV26BA77.local:631`, `rp=ipp/print`,
  `pdl=image/urf,image/jpeg,application/PCLm`. CUPS queue
  `HP_Color_LaserJet_Pro_MFP_M177fw` is idle and must not be replaced.
- **Bonjour scanner hint:** `_scanner._tcp` → **port 8289**
  (`flatbed=T feeder=T`). There is **no** `_uscan._tcp`.

## Open ports (relevant)

| Port | Role |
| --- | --- |
| 80 / 8080 / 443 | HTTP(S), LEDM, incomplete eSCL |
| 631 | IPP / AirPrint |
| 8289 | HP SOAP scan (gSOAP/2.7) — DIME JPEG when the service is healthy |
| 3911 | Microsoft WSD Scan (`POST /scanner`) — `dib` / BMP via MTOM when SOAP is wedged |
| 9100 | JetDirect raw print |

## eSCL (AirScan) on the device

`GET /eSCL/ScannerCapabilities` and `GET /eSCL/ScannerStatus` return 200
(old schema `2011/02/08` / `2011/05/03`). Capabilities list platen + ADF,
JPEG + PDF, 100/300/600 dpi.

`GET /eSCL/eSclManifest.xml` *declares* `POST /eSCL/ScanJobs`.

**`POST /eSCL/ScanJobs` returns 404** (empty body, `Server: Mrvl-R2_0`).
Native eSCL jobs are not implemented on this firmware. Image Capture cannot
talk to the printer directly even if we only advertised `_uscan._tcp`
pointing at the device.

Fixtures: `fixtures/live/escl-*.xml`.

## HP SOAP on 8289

`POST http://<host>:8289/` with `Content-Type: text/xml; charset=utf-8`.

`GetScannerElements` (HTTP **202**) returns platen + ADF, formats `jfif` and
`hpraw`, colors `BlackandWhite1`, `GrayScale8`, `RGB24`, `RGB48`. Optical
1200 dpi platen / 300 dpi ADF. Fixture:
`fixtures/live/soap-GetScannerElements.xml`.

Job cycle (same family as the M175nw / HPSimpleScan):

1. `CreateScanJobRequest` (`http://tempuri.org/wscn.xsd`) with
   `InputSource` Platen|ADF, `ColorProcessing` RGB24|GrayScale8,
   `Format` jfif, resolution in 1/1000 inch media units.
2. `GetJobInfo` until `JobState` is Processing/Completed.
3. `RetrieveImageRequest` → **DIME** (`application/dime`): SOAP record +
   `image/jpeg` (possibly chunked).

A first live `CreateScanJob` attempt using a slightly different tag layout
returned gSOAP **Error 4** (`SOAP_TAG_MISMATCH`). The client therefore emits
the HPSimpleScan-shaped `wscn:CreateScanJobRequest` ticket and retries the
short `CreateScanJob` operation name if the device rejects the first.

`scan()` timeouts on SOAP: CreateScanJob **8s**, GetJobInfo poll deadline
**20s** (4s per poll), RetrieveImage **20s**. gSOAP fault codes are not
"busy" signals: **Error 4** is `SOAP_TYPE` and **Error 13** is
`SOAP_NO_METHOD`. On timeout, any SOAP fault, or an empty retrieve, `scan()`
falls through to WSD. After a successful SOAP retrieve the client sends a
best-effort `CancelJob`.

## WSD Scan on 3911

`POST http://<host>:3911/scanner` with SOAP 1.2 + WS-Addressing.

- `Content-Type: application/soap+xml; charset=utf-8; action="<Action>"`
- `User-Agent: WSDAPI`
- Namespace `http://schemas.microsoft.com/windows/2006/08/wdp/scan`
- `CreateScanJob` with `Format` **dib** (jfif is rejected:
  `ClientErrorDocumentFormatNotSupported`)
- `RetrieveImage` returns `multipart/related` XOP; the image part is
  `image/bmp` (32-bit top-down DIB, ~2528×3465 at 300 dpi)
- The client converts BMP → JPEG / PDF / TIFF
- `ColorProcessing` must use the WSD spellings `RGB24`, `Grayscale8`,
  `BlackAndWhite1`. The SOAP spellings (`GrayScale8`, `BlackandWhite1`) are
  accepted but ignored and give a 1-bit page.
- Page shapes (captured live): RGB24 is 32-bit top-down; Grayscale8 is
  8-bit with a 256-entry gray palette; BlackAndWhite1 is 1-bit with a
  2-entry palette although `biClrUsed` says 256 (trust `bfOffBits`).
- `PlatenResolutions` are 75/150/300/600/1200. Any other value is accepted
  and silently scanned at 75 dpi, so the client rounds up to the next
  supported value and reports that resolution in the output.
- The SOAP path tries WSD on the SOAP port `/scanner` first (live: fault
  Error 8), then TCP **3911**.

### WSD job lifecycle (measured live, 2026-11-28)

- A job exists from the moment `CreateScanJob` **arrives**. If the client
  closes the connection before the answer, the job stays `Pending`
  indefinitely (observed > 60 s) while a job answered normally but never
  retrieved disappears after ~10 s.
- While any job is pending, a new `CreateScanJob` is held **~10 s** and
  then answered HTTP 500 `wscn:ServerErrorNotAcceptingJobs`
  (`fixtures/live/wsd-CreateScanJob-NotAcceptingJobs.xml`). SOAP 8289 shares
  the scan engine and reports `Processing` / `Busy` meanwhile. Before the
  fix this looked like a timeout and needed a printer restart.
- `CreateScanJob` is answered only after lamp warm-up / calibration: 0.4 s
  warm at the same resolution, **5–8 s** after switching to 600 dpi, more
  from sleep. RetrieveImage: 100 dpi colour 8 s / 2 MB, 300 dpi 9 s /
  35 MB, 600 dpi 35 s / 140 MB.
- `GetActiveJobs` (`fixtures/live/wsd-GetActiveJobs-*.xml`) answers in
  milliseconds even while a job is pending; `CancelJob` releases a pending
  job immediately (`fixtures/live/wsd-CancelJob.xml`).

`scan()` therefore, on every WSD job:

1. lists active jobs and cancels only jobs this client **abandoned**: the
   owner (`JobName` / `JobOriginatingUserName`) is `hp-m177/<machine>/<pid>`
   (machine = FNV hash of the host name; the firmware keeps the full
   string), and a job counts as abandoned when it is from this Mac and its
   pid is no longer running (or is our own pid: scans are serialised per
   device inside one process). Plain `hp-m177` (older builds) is always
   abandoned. Anything else, a live scan in another process, another Mac,
   another program, is waited out for up to 30 s and never cancelled
   (`ScannerBusy` after that);
2. treats a silent `GetActiveJobs` (no HTTP answer in 5 s, twice) as an
   unreachable service, so a dead host does not cost the long create timeout;
3. waits up to **60 s** for `CreateScanJob`, retrying `NotAcceptingJobs`
   within the 30 s busy window; if the answer never comes it cancels its own
   pending jobs before returning;
4. retrieves with a dpi-scaled timeout (**60 s** up to 300 dpi, **180 s** to
   600, 400 s above) and then always sends `CancelJob`: after a failure
   nobody will retrieve the job, and an ADF job holds its remaining pages
   until closed.

The SOAP path tries WSD on the SOAP port first and moves on to 3911 only
when that port does not speak WSD; a busy scanner, an empty ADF or a
timeout is reported once instead of being waited out twice.
`hp-m177 release` runs the same cleanup on demand (the GUI's Cancel).

The cleanup also runs before SOAP and eSCL attempts, since a pending WSD job
blocks the shared engine for every protocol.

`scan()` on a newly added host prefers **native eSCL ScanJobs** when
`GET /eSCL/ScanJobs` is not 404, else HP SOAP, else WSD. The AirScan
Bonjour instance is `{MakeAndModel} Scanner` from that probe (M177fw stays
**HP Color LaserJet Pro MFP M177fw Scanner**).

## Local eSCL facade

`hp-m177-bridge` implements modern eSCL (`2011/05/03`) toward the Mac and
calls the shared `scan()` backend toward the MFP (SOAP, WSD, or native eSCL
as recorded on the device — not SOAP-only). Tests drive this against
`hp-m177-fake`. Image Capture sees platen+ADF, color+gray, JPEG+PDF. The
AppKit **Add Scanner to macOS** action (and `--exec macos`) launches this
binary and advertises `{probed MakeAndModel} Scanner` (on the validated
M177fw that is **HP Color LaserJet Pro MFP M177fw Scanner**) so
Image Capture, Preview, and other programs can scan.

ScanSettings `ScanRegion` is forwarded into `scan()`: PWG eSCL offsets and
sizes in **1/300 inch** (`pwg:XOffset` / `Width` / `Height`) are converted
to the SOAP ticket’s **1/1000 inch**. ScannerStatus `AdfState` is
`ScannerAdfLoaded` or `ScannerAdfEmpty` from paper-in-feeder (`PaperInADF`
via `set_adf_loaded` / `refresh_adf_from_device`), not from whether the
hardware merely has an ADF.

PDF output is always a **one-page** JPEG wrapper (`finalize()` keeps the
first retrieved page). TIFF is produced locally by the CLI/GUI; the eSCL
facade advertises JPEG and PDF only.

## DIME

See `src/dime.rs` (draft-nielsen-dime-02). **Spec-faithful** (not a live
M177fw retrieve) fixture: `fixtures/dime-jpeg.bin`. Continuation (CF)
chunks are concatenated by `extract_image`;
`fixtures/dime-jpeg-chunked.bin` covers that path.

Live WSD RetrieveImage MTOM/XOP (captured 2026-08-21 from this MFP, 100
dpi platen) is `fixtures/live/wsd-RetrieveImage.mtom`. Live SOAP
RetrieveImage DIME JPEG was not captured: CreateScanJob on TCP 8289
returned Error 13. That is gSOAP `SOAP_NO_METHOD` (and Error 4 is
`SOAP_TYPE`), not "busy": on this firmware SOAP CreateScanJob faults even
when the scanner is idle.
