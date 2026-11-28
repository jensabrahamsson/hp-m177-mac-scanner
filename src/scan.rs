//! Unified scan job cycle. CLI, GUI, and the eSCL facade all call `scan()`.

use crate::dime;
use crate::error::{Error, Result};
use crate::imagefmt;
use crate::model::{
    DeviceRecord, JobProtocol, OutputFormat, ScanOutput, ScanRequest, ScanSource,
    DEFAULT_SOAP_PORT, DEFAULT_WSD_PORT,
};
use crate::soap;
use crate::transport::{HttpRequest, HttpResponse, Transport};
use crate::wsd;
use std::thread;
use std::time::{Duration, Instant};

const SOAP_FAST_TIMEOUT: Duration = Duration::from_secs(8);
const SOAP_JOBINFO_TIMEOUT: Duration = Duration::from_secs(4);
const SOAP_JOBINFO_DEADLINE: Duration = Duration::from_secs(20);
const SOAP_RETRIEVE_TIMEOUT: Duration = Duration::from_secs(20);
/// Live: CreateScanJob is answered only after lamp warm-up / calibration
/// (6–10+ s on a resolution change or wake from sleep). Giving up earlier
/// leaves a pending job that blocks the MFP, so wait generously.
const WSD_CREATE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long another computer's job may hold the scanner before we give up.
const WSD_BUSY_DEADLINE: Duration = Duration::from_secs(30);
const WSD_BUSY_POLL: Duration = Duration::from_secs(1);

#[cfg(test)]
thread_local! {
    /// Unit tests shorten the busy deadline so the give-up path runs in
    /// about a second instead of 30.
    static TEST_BUSY_DEADLINE: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn wsd_busy_deadline() -> Duration {
    #[cfg(test)]
    if let Some(d) = TEST_BUSY_DEADLINE.with(|c| c.get()) {
        return d;
    }
    WSD_BUSY_DEADLINE
}
const WSD_JOB_ADMIN_TIMEOUT: Duration = Duration::from_secs(5);
/// A connect timeout (no SYN-ACK) means the scanner is not reachable yet:
/// waking up, the Mac's Wi-Fi reconnecting, or a firewall prompt holding the
/// connection. Keep knocking this long before giving up.
const WSD_WAKE_DEADLINE: Duration = Duration::from_secs(90);
const WSD_WAKE_POLL: Duration = Duration::from_secs(1);
const SOAP_BUSY_RETRIES: u32 = 3;
const SOAP_BUSY_WAIT: Duration = Duration::from_millis(800);

/// What the scanner is doing right now, for status text in the CLI / GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Talking to the device, clearing leftovers.
    Connecting,
    /// Another computer's job holds the scanner.
    WaitingForOtherJob,
    /// Job sent; the MFP warms the lamp and calibrates before it answers.
    WarmingUp,
    /// The scan head is moving and the image is streaming in.
    Scanning,
    /// Converting and writing the file.
    Saving,
}

impl Progress {
    /// Stable token for `hp-m177 scan --progress` (`progress: <token>`).
    pub fn token(self) -> &'static str {
        match self {
            Progress::Connecting => "connecting",
            Progress::WaitingForOtherJob => "waiting-for-other-job",
            Progress::WarmingUp => "warming-up",
            Progress::Scanning => "scanning",
            Progress::Saving => "saving",
        }
    }
}

type Sink = std::rc::Rc<dyn Fn(Progress)>;

thread_local! {
    static PROGRESS: std::cell::RefCell<Option<Sink>> = std::cell::RefCell::new(None);
}

fn report(p: Progress) {
    // Clone out first so the sink may itself scan without a BorrowMutError.
    let sink = PROGRESS.with(|cell| cell.borrow().clone());
    if let Some(sink) = sink {
        sink(p);
    }
}

/// Restores the previous sink even if scan() panics.
struct SinkGuard(Option<Sink>);

impl Drop for SinkGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        PROGRESS.with(|cell| *cell.borrow_mut() = prev);
    }
}

/// One job at a time per device per process: the MFP runs one job anyway,
/// and it makes any job carrying our own pid on that device a leftover we
/// may cancel.
fn device_lock(device: &DeviceRecord) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let port = match device.job {
        JobProtocol::Soap { port } | JobProtocol::Wsd { port } | JobProtocol::Escl { port } => port,
    };
    let key = format!("{}:{port}", device.host);
    let mut map = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    map.entry(key).or_default().clone()
}

/// `scan()` that reports each phase to `on_progress` (same thread).
pub fn scan_with_progress(
    transport: &dyn Transport,
    device: &DeviceRecord,
    req: &ScanRequest,
    on_progress: impl Fn(Progress) + 'static,
) -> Result<ScanOutput> {
    let sink: Sink = std::rc::Rc::new(on_progress);
    let _guard = SinkGuard(PROGRESS.with(|cell| cell.replace(Some(sink))));
    scan(transport, device, req)
}

/// Cancel every job this client abandoned on the device (never a running
/// scan's, never anyone else's). Returns how many were cancelled.
pub fn release_own_jobs(transport: &dyn Transport, device: &DeviceRecord) -> usize {
    let lock = device_lock(device);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    release_abandoned(transport, device)
}

fn release_abandoned(transport: &dyn Transport, device: &DeviceRecord) -> usize {
    let mut ports = vec![DEFAULT_WSD_PORT];
    match device.job {
        JobProtocol::Soap { port } | JobProtocol::Wsd { port } | JobProtocol::Escl { port } => {
            ports.insert(0, port)
        }
    }
    ports.dedup();
    let mut cancelled = 0;
    for p in ports {
        // No wake wait here: a sleeping WSD port is waited for once the scan
        // is committed to WSD (`wsd_create_when_free`).
        let (n, _) = wsd_release_own_jobs(transport, &wsd::scanner_url(&device.host, p), false);
        cancelled += n;
    }
    cancelled
}

pub fn scan(
    transport: &dyn Transport,
    device: &DeviceRecord,
    req: &ScanRequest,
) -> Result<ScanOutput> {
    req.validate()?;
    let lock = device_lock(device);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    report(Progress::Connecting);
    // Every protocol shares one scan engine: a job we left pending on WSD
    // shows up as "Processing/Busy" on SOAP and eSCL too.
    release_abandoned(transport, device);
    match &device.job {
        JobProtocol::Soap { port } => soap_then_wsd(transport, &device.host, *port, req),
        JobProtocol::Escl { port } => match escl_scan(transport, &device.host, *port, req) {
            Ok(out) => Ok(out),
            Err(e) if should_fallback_from_escl(&e) => {
                escl_then_soap_wsd(transport, &device.host, *port, req, e)
            }
            Err(e) => Err(e),
        },
        JobProtocol::Wsd { port } => wsd_scan(transport, &device.host, *port, req),
    }
}

fn soap_then_wsd(transport: &dyn Transport, host: &str, port: u16, req: &ScanRequest) -> Result<ScanOutput> {
    {
        match soap_scan(transport, host, port, req) {
            Ok(out) => Ok(out),
            Err(e) if should_fallback_to_wsd(&e) => wsd_after_soap(transport, host, port, req, e),
            Err(e) => Err(e),
        }
    }
}

fn should_fallback_to_wsd(e: &Error) -> bool {
    match e {
        Error::AdfEmpty | Error::InvalidRequest(_) => false,
        Error::Transport { .. } | Error::Timeout(_) | Error::Http { .. } => true,
        Error::Protocol(msg) => {
            let n = msg.to_ascii_lowercase();
            n.contains("error 4")
                || n.contains("error 13")
                || n.contains("error ")
                || n.contains("tag_mismatch")
                || n.contains("tag mismatch")
                || n.contains("documentformatnotsupported")
                || n.contains("no image")
                || n.contains("retrieveimage")
                || n.contains("fault")
                || n.contains("http ")
                || n.contains("404")
                || n.contains("scanjobs")
        }
        _ => false,
    }
}

fn should_fallback_from_escl(e: &Error) -> bool {
    if should_fallback_to_wsd(e) {
        return true;
    }
    let n = e.to_string().to_ascii_lowercase();
    n.contains("escl") || n.contains("404") || n.contains("scanjobs")
}

fn escl_then_soap_wsd(
    transport: &dyn Transport,
    host: &str,
    escl_port: u16,
    req: &ScanRequest,
    escl_err: Error,
) -> Result<ScanOutput> {
    match soap_scan(transport, host, escl_port, req) {
        Ok(out) => return Ok(out),
        Err(e) if should_fallback_to_wsd(&e) => {
            if let Ok(out) = wsd_after_soap(transport, host, escl_port, req, e) {
                return Ok(out);
            }
        }
        Err(_) => {}
    }
    if escl_port != DEFAULT_SOAP_PORT {
        match soap_scan(transport, host, DEFAULT_SOAP_PORT, req) {
            Ok(out) => return Ok(out),
            Err(e) if should_fallback_to_wsd(&e) => {
                return wsd_after_soap(transport, host, DEFAULT_SOAP_PORT, req, e).map_err(|w| {
                    Error::msg(format!(
                        "eSCL ScanJobs failed ({escl_err}); SOAP/WSD failed ({w})"
                    ))
                });
            }
            Err(e) => {
                return Err(Error::msg(format!(
                    "eSCL ScanJobs failed ({escl_err}); SOAP failed ({e})"
                )));
            }
        }
    }
    wsd_scan(transport, host, DEFAULT_WSD_PORT, req).map_err(|w| {
        Error::msg(format!(
            "eSCL ScanJobs failed ({escl_err}); SOAP/WSD failed ({w})"
        ))
    })
}

fn wsd_after_soap(
    transport: &dyn Transport,
    host: &str,
    soap_port: u16,
    req: &ScanRequest,
    soap_err: Error,
) -> Result<ScanOutput> {
    match wsd_scan(transport, host, soap_port, req) {
        Ok(out) => Ok(out),
        // The SOAP port answered as a WSD scanner and the job itself failed
        // (busy, empty ADF, timeout): a second full attempt on 3911 would
        // only double the wait on the same engine.
        Err(w) if !wsd_service_absent(&w) => Err(w),
        Err(w) => wsd_scan(transport, host, DEFAULT_WSD_PORT, req).map_err(|w2| {
            if matches!(w2, Error::ScannerBusy(_) | Error::AdfEmpty) {
                return w2;
            }
            let soap_s = soap_err.to_string().to_ascii_lowercase();
            if req.source == ScanSource::Adf
                && (soap_s.contains("no image") || soap_s.contains("retrieveimage"))
            {
                Error::AdfEmpty
            } else {
                Error::msg(format!(
                    "SOAP on :{soap_port} failed ({soap_err}); WSD failed ({w}; {w2})"
                ))
            }
        }),
    }
}

/// Errors that mean "no WSD scan service here" (live 8289/scanner: Error 8).
fn wsd_service_absent(e: &Error) -> bool {
    matches!(e, Error::Protocol(_) | Error::Http { .. } | Error::Transport { .. })
}

fn soap_scan(
    transport: &dyn Transport,
    host: &str,
    port: u16,
    req: &ScanRequest,
) -> Result<ScanOutput> {
    if req.source == ScanSource::Adf {
        // Best-effort empty-ADF check from a fresh GetScannerElements.
        if let Ok(caps) = fetch_caps(transport, host, port) {
            if !caps.paper_in_adf {
                // Still attempt the job: the fake and some firmware report
                // PaperInADF late. The retrieve fault is the source of truth.
            }
        }
    }
    wait_until_idle(transport, host, port);
    let url = format!("http://{host}:{port}/");
    report(Progress::WarmingUp);
    let created = create_job_retrying(transport, &url, req)?;
    wait_for_job(transport, &url, &created.job_id)?;
    report(Progress::Scanning);
    let mut pages: Vec<Vec<u8>> = Vec::new();
    loop {
        match retrieve(transport, &url, &created.job_id, &created.job_token) {
            Ok(bytes) => pages.push(normalize_image(bytes, req.color)?),
            Err(Error::Protocol(msg)) if soap::is_no_images_fault(&msg) => break,
            Err(Error::Http { detail, .. }) if soap::is_no_images_fault(&detail) => break,
            Err(e) => {
                if pages.is_empty() {
                    return Err(e);
                }
                break;
            }
        }
        if req.source == ScanSource::Platen {
            break;
        }
        if pages.len() >= 50 {
            break;
        }
    }
    if pages.is_empty() {
        // Eligible for WSD fallback (including ADF). AdfEmpty is only
        // returned after WSD also produced no pixels.
        return Err(Error::protocol("RetrieveImage returned no image data"));
    }
    let _ = cancel_job(transport, &url, &created.job_id);
    report(Progress::Saving);
    finalize(pages, req)
}

fn wait_until_idle(transport: &dyn Transport, host: &str, port: u16) {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let remain = deadline.saturating_duration_since(Instant::now());
        if remain.is_zero() {
            return;
        }
        let t = remain.min(SOAP_FAST_TIMEOUT);
        match fetch_caps_timeout(transport, host, port, t) {
            Ok(caps) if caps.state.eq_ignore_ascii_case("idle") => return,
            Err(Error::Transport { .. }) | Err(Error::Timeout(_)) => return,
            _ => {}
        }
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// gSOAP "Error 13" is SOAP_NO_METHOD (the operation name is unknown), not
/// "busy": retrying it only delays the WSD fallback.
fn is_device_busy(e: &Error) -> bool {
    let n = e.to_string().to_ascii_lowercase();
    n.contains("busy")
        || n.contains("in use")
        || n.contains("job already")
        || n.contains("device not ready")
}

fn create_job_retrying(
    transport: &dyn Transport,
    url: &str,
    req: &ScanRequest,
) -> Result<soap::CreatedJob> {
    let mut last = Error::protocol("CreateScanJob failed");
    for attempt in 0..SOAP_BUSY_RETRIES {
        let scan_id = uuid::Uuid::new_v4().to_string();
        match create_job(transport, url, req, &scan_id) {
            Ok(job) => return Ok(job),
            Err(e) if is_device_busy(&e) && attempt + 1 < SOAP_BUSY_RETRIES => {
                last = e;
                thread::sleep(SOAP_BUSY_WAIT);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

fn cancel_job(transport: &dyn Transport, url: &str, job_id: &str) -> Result<()> {
    let xml = soap::cancel_job_xml(job_id);
    let req = HttpRequest::post(url, xml.into_bytes(), soap::SOAP_CONTENT_TYPE)
        .with_timeout(Duration::from_secs(3));
    let _ = transport.execute(req);
    Ok(())
}

fn create_job(
    transport: &dyn Transport,
    url: &str,
    req: &ScanRequest,
    scan_id: &str,
) -> Result<soap::CreatedJob> {
    let post = |xml: String| {
        transport.execute(
            HttpRequest::post(url, xml.into_bytes(), soap::SOAP_CONTENT_TYPE)
                .with_timeout(SOAP_FAST_TIMEOUT),
        )
    };
    let parse_or_detail = |r: crate::transport::HttpResponse| soap::parse_create_job(&r.text());
    match post(soap::create_scan_job_xml(req, scan_id)) {
        Ok(r) => match parse_or_detail(r) {
            Ok(job) => Ok(job),
            Err(first) => match post(soap::create_scan_job_short_xml(req, scan_id)) {
                Ok(r2) => soap::parse_create_job(&r2.text()).or(Err(first)),
                Err(Error::Http { detail, .. }) => {
                    soap::parse_create_job(&detail).or(Err(first))
                }
                Err(_) => Err(first),
            },
        },
        Err(Error::Http { status, detail, .. }) if status == 400 || status == 500 => {
            if let Ok(job) = soap::parse_create_job(&detail) {
                return Ok(job);
            }
            match post(soap::create_scan_job_short_xml(req, scan_id)) {
                Ok(r) => soap::parse_create_job(&r.text()),
                Err(Error::Http { detail: d2, .. }) => soap::parse_create_job(&d2),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn wait_for_job(transport: &dyn Transport, url: &str, job_id: &str) -> Result<()> {
    let deadline = Instant::now() + SOAP_JOBINFO_DEADLINE;
    let mut last = String::new();
    while Instant::now() < deadline {
        let xml = soap::get_job_info_xml(job_id);
        match post_xml_timeout(transport, url, xml.as_bytes(), SOAP_JOBINFO_TIMEOUT) {
            Ok(body) => {
                last = body.clone();
                if let Some(fault) = soap::soap_fault(&body) {
                    return Err(Error::protocol(fault));
                }
                if let Ok(info) = soap::parse_job_info(&body) {
                    if info.image_ready() || info.finished() {
                        return Ok(());
                    }
                } else {
                    // Unparseable and not a fault: skip ahead to RetrieveImage.
                    return Ok(());
                }
            }
            Err(Error::Http { .. }) => return Ok(()),
            Err(e) => return Err(e),
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(Error::Timeout(SOAP_JOBINFO_DEADLINE).or_context(&last))
}

trait OrContext {
    fn or_context(self, extra: &str) -> Error;
}

impl OrContext for Error {
    fn or_context(self, extra: &str) -> Error {
        if extra.is_empty() {
            self
        } else {
            Error::msg(format!("{self}; last body: {extra}"))
        }
    }
}

fn retrieve(
    transport: &dyn Transport,
    url: &str,
    job_id: &str,
    token: &str,
) -> Result<Vec<u8>> {
    let xml = soap::retrieve_image_xml(job_id, token);
    let req = HttpRequest::post(url, xml.into_bytes(), soap::SOAP_CONTENT_TYPE)
        .with_timeout(SOAP_RETRIEVE_TIMEOUT);
    let resp = match transport.execute(req) {
        Ok(r) => r,
        Err(e) => return Err(e),
    };
    if resp.body.starts_with(b"%PDF") || imagefmt::is_jpeg(&resp.body) {
        return Ok(resp.body);
    }
    if looks_like_dime(&resp) {
        return dime::extract_image(&resp.body);
    }
    // Some stacks return raw JPEG after a SOAP XML prefix without DIME.
    if let Some(soi) = find_sub(&resp.body, &[0xff, 0xd8]) {
        return Ok(resp.body[soi..].to_vec());
    }
    if let Ok(text) = std::str::from_utf8(&resp.body) {
        if let Some(fault) = soap::soap_fault(text) {
            return Err(Error::protocol(fault));
        }
    }
    dime::extract_image(&resp.body)
}

fn looks_like_dime(resp: &HttpResponse) -> bool {
    resp.header("Content-Type")
        .map(|c| c.to_ascii_lowercase().contains("dime"))
        .unwrap_or(false)
        || resp.body.len() >= 12 && (resp.body[0] >> 3) == 1
}

fn normalize_image(bytes: Vec<u8>, color: crate::model::ColorMode) -> Result<Vec<u8>> {
    let jpeg = if imagefmt::is_jpeg(&bytes) || bytes.starts_with(&[0xff, 0xd8]) {
        bytes
    } else if imagefmt::is_pdf(&bytes) {
        return Ok(bytes);
    } else if imagefmt::is_bmp(&bytes) || imagefmt::is_dib(&bytes) {
        imagefmt::raster_to_jpeg(&bytes)?
    } else {
        return Err(Error::protocol(
            "retrieved payload is neither JPEG, PDF, nor BMP",
        ));
    };
    if color == crate::model::ColorMode::Lineart && imagefmt::is_jpeg(&jpeg) {
        match imagefmt::apply_lineart_jpeg(&jpeg) {
            Ok(bw) => Ok(bw),
            Err(_) => Ok(jpeg),
        }
    } else {
        Ok(jpeg)
    }
}

fn finalize(pages: Vec<Vec<u8>>, req: &ScanRequest) -> Result<ScanOutput> {
    let first = pages.into_iter().next().unwrap();
    let bytes = match req.format {
        OutputFormat::Jpeg => {
            if imagefmt::is_jpeg(&first) {
                first
            } else {
                return Err(Error::protocol("device did not return a JPEG"));
            }
        }
        OutputFormat::Pdf => {
            if imagefmt::is_pdf(&first) {
                first
            } else {
                imagefmt::jpeg_to_pdf_at_dpi(&first, req.dpi.max(1))?
            }
        }
        OutputFormat::Tiff => {
            if imagefmt::is_tiff(&first) {
                first
            } else if imagefmt::is_jpeg(&first) {
                imagefmt::jpeg_to_tiff(&first, req.dpi)?
            } else if imagefmt::is_bmp(&first) || imagefmt::is_dib(&first) {
                let (w, h, rgb) = imagefmt::decode_bmp_or_dib(&first)?;
                imagefmt::rgb_to_tiff(&rgb, w, h, req.dpi)?
            } else {
                return Err(Error::protocol("cannot build TIFF from scan payload"));
            }
        }
    };
    Ok(ScanOutput {
        bytes,
        format: req.format,
        source: req.source,
        color: req.color,
        dpi: req.dpi,
    })
}

fn escl_scan(
    transport: &dyn Transport,
    host: &str,
    port: u16,
    req: &ScanRequest,
) -> Result<ScanOutput> {
    report(Progress::WarmingUp);
    let base = format!("http://{host}:{port}/eSCL");
    let body = crate::escl::scan_settings_xml(req);
    let resp = transport
        .execute(
            HttpRequest::post(
                format!("{base}/ScanJobs"),
                body.into_bytes(),
                "text/xml",
            )
            .with_timeout(SOAP_FAST_TIMEOUT),
        )
        .or_else(|e| match e {
            Error::Http { status, detail, .. } => Err(Error::protocol(format!(
                "eSCL ScanJobs failed ({status}): {detail}"
            ))),
            other => Err(other),
        })?;
    let location = resp
        .header("Location")
        .map(|s| s.to_string())
        .ok_or_else(|| Error::protocol("eSCL ScanJobs response missing Location"))?;
    let doc_url = if location.contains("NextDocument") {
        location
    } else {
        format!("{}/NextDocument", location.trim_end_matches('/'))
    };
    let mut last_err = None;
    for _ in 0..40 {
        match transport.execute(HttpRequest::get(&doc_url).with_timeout(SOAP_FAST_TIMEOUT)) {
            Ok(r) if r.is_success() && !r.body.is_empty() => {
                return finalize(vec![r.body], req);
            }
            Ok(r) if r.status == 503 || r.status == 404 => {
                last_err = Some(format!("HTTP {}", r.status));
            }
            Ok(r) => last_err = Some(format!("HTTP {}", r.status)),
            Err(e) => last_err = Some(e.to_string()),
        }
        thread::sleep(Duration::from_millis(200));
    }
    Err(Error::protocol(format!(
        "eSCL NextDocument failed: {}",
        last_err.unwrap_or_else(|| "no body".into())
    )))
}

fn fetch_caps(
    transport: &dyn Transport,
    host: &str,
    port: u16,
) -> Result<crate::model::SoapCapabilities> {
    fetch_caps_timeout(transport, host, port, SOAP_FAST_TIMEOUT)
}

fn fetch_caps_timeout(
    transport: &dyn Transport,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<crate::model::SoapCapabilities> {
    let url = format!("http://{host}:{port}/");
    let body = post_xml_timeout(
        transport,
        &url,
        soap::get_scanner_elements_xml().as_bytes(),
        timeout,
    )?;
    soap::parse_capabilities(&body)
}

fn post_xml_timeout(
    transport: &dyn Transport,
    url: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<String> {
    let req = HttpRequest::post(url, body.to_vec(), soap::SOAP_CONTENT_TYPE).with_timeout(timeout);
    match transport.execute(req) {
        Ok(r) => Ok(r.text()),
        Err(Error::Http { detail, .. }) => Ok(detail),
        Err(e) => Err(e),
    }
}

/// BMP transfer time grows with the square of the resolution (live 300 dpi
/// colour: 9 s / 35 MB; 600 dpi: 35 s / 140 MB).
fn wsd_retrieve_timeout(dpi: u32) -> Duration {
    match dpi {
        0..=300 => Duration::from_secs(60),
        301..=600 => Duration::from_secs(180),
        _ => Duration::from_secs(400),
    }
}

/// One WSD job, end to end. The MFP keeps a job from the moment
/// CreateScanJob arrives until RetrieveImage or CancelJob, and while any job
/// is pending it refuses new ones. So: clear our own leftovers first, wait
/// out other computers' jobs, wait through calibration, and cancel the job
/// on every failure after it exists. Nothing may be left on the device.
fn wsd_scan(
    transport: &dyn Transport,
    host: &str,
    port: u16,
    req: &ScanRequest,
) -> Result<ScanOutput> {
    let url = wsd::scanner_url(host, port);
    // The output must state the resolution the device really scans at.
    let req = &ScanRequest {
        dpi: wsd::resolution_for(req.dpi),
        ..req.clone()
    };
    let created = wsd_create_when_free(transport, &url, req)?;
    let result = wsd_retrieve(transport, &url, req, &created);
    // Always close the job: after an error nobody will retrieve it, and an
    // ADF job keeps its remaining pages (blocking the MFP) until closed.
    // On a completed platen job this is a harmless JobIdNotFound.
    wsd_cancel(transport, &url, &created.job_id);
    result
}

fn wsd_create_when_free(
    transport: &dyn Transport,
    url: &str,
    req: &ScanRequest,
) -> Result<soap::CreatedJob> {
    let busy_since = Instant::now();
    loop {
        let foreign = match wsd_release_own_jobs(transport, url, true).1 {
            Engine::Free => None,
            Engine::HeldBy(id) => Some(id),
            // GetActiveJobs answers in milliseconds even while a job is
            // pending, so silence means the service is gone: do not spend
            // the long calibration timeout on it.
            Engine::Silent(e) => return Err(e),
        };
        if let Some(other) = foreign {
            report(Progress::WaitingForOtherJob);
            if busy_since.elapsed() >= wsd_busy_deadline() {
                return Err(Error::ScannerBusy(format!("job {other} is still pending")));
            }
            thread::sleep(WSD_BUSY_POLL);
            continue;
        }
        report(Progress::WarmingUp);
        let xml = wsd::create_scan_job_xml(url, req);
        let answer = match transport.execute(wsd::request(url, wsd::ACTION_CREATE, xml, WSD_CREATE_TIMEOUT)) {
            Ok(r) => r.text(),
            Err(Error::Http { detail, .. }) => detail,
            Err(e) => {
                // The device may have created the job even though we never
                // saw the answer. Do not leave it holding the scanner.
                release_this_process_jobs(transport, url);
                return Err(e);
            }
        };
        if wsd::is_not_accepting_jobs(&answer) {
            report(Progress::WaitingForOtherJob);
            if busy_since.elapsed() >= wsd_busy_deadline() {
                return Err(Error::ScannerBusy("the scanner is not accepting jobs".into()));
            }
            thread::sleep(WSD_BUSY_POLL);
            continue;
        }
        return soap::parse_create_job(&answer).map_err(|e| {
            release_this_process_jobs(transport, url);
            e
        });
    }
}

fn release_this_process_jobs(transport: &dyn Transport, url: &str) {
    let _ = wsd_release_own_jobs(transport, url, false);
}

enum Engine {
    /// No pending job (or firmware without GetActiveJobs).
    Free,
    /// Another computer's job holds the scanner.
    HeldBy(String),
    /// The WSD service did not answer at all.
    Silent(Error),
}

/// Cancel every pending job this client abandoned; report how many, and
/// who, if anyone, still holds the scanner. Caller holds the device lock.
fn wsd_release_own_jobs(transport: &dyn Transport, url: &str, wait_for_wake: bool) -> (usize, Engine) {
    let list = || {
        transport.execute(wsd::request(
            url,
            wsd::ACTION_GET_ACTIVE_JOBS,
            wsd::get_active_jobs_xml(url),
            WSD_JOB_ADMIN_TIMEOUT,
        ))
    };
    // One retry: a single dropped answer must not fail the scan; two in a
    // row mean the service is gone. A port that ignores connects is not
    // reachable yet, not gone: knock until it answers.
    let started = Instant::now();
    let mut answer = match list() {
        Err(e) if !e.is_connect_timeout() => list(),
        first => first,
    };
    let asleep = |a: &Result<_>| matches!(a, Err(e) if e.is_connect_timeout());
    if wait_for_wake && asleep(&answer) {
        report(Progress::WarmingUp);
    }
    while wait_for_wake && asleep(&answer) && started.elapsed() < WSD_WAKE_DEADLINE {
        thread::sleep(WSD_WAKE_POLL);
        answer = list();
    }
    let xml = match answer {
        Ok(r) => r.text(),
        Err(e @ (Error::Transport { .. } | Error::Timeout(_))) => return (0, Engine::Silent(e)),
        Err(_) => return (0, Engine::Free),
    };
    let mut cancelled = 0;
    let mut held_by = None;
    for job in wsd::parse_active_jobs(&xml) {
        if job.is_abandoned_by_us() {
            wsd_cancel(transport, url, &job.id);
            cancelled += 1;
        } else if held_by.is_none() {
            held_by = Some(job.id);
        }
    }
    (cancelled, held_by.map_or(Engine::Free, Engine::HeldBy))
}

fn wsd_cancel(transport: &dyn Transport, url: &str, job_id: &str) {
    let _ = transport.execute(wsd::request(
        url,
        wsd::ACTION_CANCEL,
        wsd::cancel_job_xml(url, job_id),
        WSD_JOB_ADMIN_TIMEOUT,
    ));
}

fn wsd_retrieve(
    transport: &dyn Transport,
    url: &str,
    req: &ScanRequest,
    created: &soap::CreatedJob,
) -> Result<ScanOutput> {
    let retrieve_xml = wsd::retrieve_image_xml(url, &created.job_id, &created.job_token);
    let mut last = None;
    report(Progress::Scanning);
    for _ in 0..2 {
        match transport.execute(wsd::request(
            url,
            wsd::ACTION_RETRIEVE,
            retrieve_xml.clone(),
            wsd_retrieve_timeout(req.dpi),
        )) {
            Ok(r) => {
                report(Progress::Saving);
                let raw = wsd::extract_image(&r.body)?;
                let jpeg = normalize_image(raw, req.color)?;
                return finalize(vec![jpeg], req);
            }
            Err(Error::Http { detail, .. }) if soap::is_no_images_fault(&detail) => {
                if req.source == ScanSource::Adf {
                    return Err(Error::AdfEmpty);
                }
                last = Some(detail);
                thread::sleep(Duration::from_millis(50));
            }
            Err(Error::Http { detail, .. }) => {
                last = Some(detail);
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(e),
        }
    }
    Err(Error::protocol(format!(
        "WSD RetrieveImage failed: {}",
        last.unwrap_or_default()
    )))
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Write `output` to `req.output` or a generated path in `cwd`.
pub fn write_output(output: &ScanOutput, dest: &std::path::Path) -> Result<std::path::PathBuf> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| Error::Output {
                path: dest.to_path_buf(),
                detail: e.to_string(),
            })?;
        }
    }
    std::fs::write(dest, &output.bytes).map_err(|e| Error::Output {
        path: dest.to_path_buf(),
        detail: e.to_string(),
    })?;
    Ok(dest.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeDevice, FakeOptions};
    use crate::model::{ColorMode, DeviceRecord, OutputFormat};
    use crate::transport::UreqTransport;

    #[test]
    fn job_timeouts_match_short_policy() {
        assert_eq!(SOAP_FAST_TIMEOUT, Duration::from_secs(8));
        assert_eq!(SOAP_JOBINFO_TIMEOUT, Duration::from_secs(4));
        assert_eq!(SOAP_JOBINFO_DEADLINE, Duration::from_secs(20));
        assert_eq!(SOAP_RETRIEVE_TIMEOUT, Duration::from_secs(20));
        assert!(WSD_CREATE_TIMEOUT >= Duration::from_secs(30));
        assert!(wsd_retrieve_timeout(300) <= Duration::from_secs(90));
        assert!(wsd_retrieve_timeout(600) >= Duration::from_secs(120));
    }

    #[test]
    fn wsd_retrieve_timeout_grows_with_resolution() {
        assert_eq!(wsd_retrieve_timeout(75), Duration::from_secs(60));
        assert_eq!(wsd_retrieve_timeout(300), Duration::from_secs(60));
        assert_eq!(wsd_retrieve_timeout(301), Duration::from_secs(180));
        assert_eq!(wsd_retrieve_timeout(600), Duration::from_secs(180));
        assert_eq!(wsd_retrieve_timeout(1200), Duration::from_secs(400));
    }

    #[test]
    fn progress_tokens_are_stable() {
        let all = [
            Progress::Connecting,
            Progress::WaitingForOtherJob,
            Progress::WarmingUp,
            Progress::Scanning,
            Progress::Saving,
        ];
        let tokens: Vec<&str> = all.iter().map(|p| p.token()).collect();
        assert_eq!(
            tokens,
            ["connecting", "waiting-for-other-job", "warming-up", "scanning", "saving"]
        );
    }

    #[test]
    fn only_protocol_trouble_falls_back_to_wsd() {
        assert!(!should_fallback_to_wsd(&Error::AdfEmpty));
        assert!(!should_fallback_to_wsd(&Error::InvalidRequest("dpi".into())));
        assert!(!should_fallback_to_wsd(&Error::ScannerBusy("job 1".into())));
        assert!(!should_fallback_to_wsd(&Error::protocol("payload is not an image")));
        assert!(should_fallback_to_wsd(&Error::protocol("SOAP-ENV:Sender: Error 4")));
        assert!(should_fallback_to_wsd(&Error::Timeout(Duration::from_secs(1))));
        assert!(!should_fallback_from_escl(&Error::ScannerBusy("job 1".into())));
        assert!(should_fallback_from_escl(&Error::msg("eSCL NextDocument failed")));
    }

    /// Live: the MFP's own copy job refuses WSD jobs without listing one.
    /// Past the deadline the user gets "busy", having been told we wait.
    #[test]
    fn wsd_refusing_jobs_past_the_deadline_is_scanner_busy() {
        let fake = FakeDevice::start_with(FakeOptions {
            wsd_not_accepting_creates: u32::MAX,
            ..FakeOptions::default()
        })
        .unwrap();
        let rec = DeviceRecord {
            id: "busy".into(),
            name: "M177fw".into(),
            host: fake.host(),
            job: JobProtocol::Wsd { port: fake.port() },
            has_escl_caps: true,
            has_platen: true,
            has_adf: true,
            uuid: None,
        };
        let req = ScanRequest {
            source: ScanSource::Platen,
            color: ColorMode::Color,
            dpi: 100,
            format: OutputFormat::Jpeg,
            output: None,
            region: None,
        };
        TEST_BUSY_DEADLINE.with(|c| c.set(Some(Duration::from_millis(1500))));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = seen.clone();
        let started = Instant::now();
        let result = scan_with_progress(&UreqTransport::default(), &rec, &req, move |p| {
            sink.borrow_mut().push(p)
        });
        TEST_BUSY_DEADLINE.with(|c| c.set(None));
        let err = result.unwrap_err();
        assert!(matches!(err, Error::ScannerBusy(_)), "{err}");
        assert!(err.to_string().contains("not accepting jobs"), "{err}");
        assert!(seen.borrow().contains(&Progress::WaitingForOtherJob), "{:?}", seen.borrow());
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
        assert!(fake.active_wsd_jobs().is_empty());
    }

    #[test]
    fn soap_adf_two_pages_finalize_keeps_one_jpeg() {
        let fake = FakeDevice::start_with(FakeOptions {
            adf_pages: 2,
            paper_in_adf: true,
            ..FakeOptions::default()
        })
        .unwrap();
        let rec = DeviceRecord {
            id: "adf2".into(),
            name: "M177fw".into(),
            host: fake.host(),
            job: JobProtocol::Soap { port: fake.port() },
            has_escl_caps: true,
            has_platen: true,
            has_adf: true,
            uuid: None,
        };
        let t = UreqTransport::default();
        let req = ScanRequest {
            source: ScanSource::Adf,
            color: ColorMode::Color,
            dpi: 300,
            format: OutputFormat::Jpeg,
            output: None,
            region: None,
        };
        let out = scan(&t, &rec, &req).expect("ADF two-page SOAP");
        assert!(imagefmt::is_jpeg(&out.bytes));
        let sois = out
            .bytes
            .windows(2)
            .filter(|w| *w == [0xff, 0xd8])
            .count();
        assert_eq!(sois, 1, "finalize must keep only the first page");
        let retrieves = fake.retrieve_count();
        assert!(
            retrieves >= 2,
            "SOAP must retrieve more than one ADF page before dropping extras: {retrieves}"
        );
    }
}
