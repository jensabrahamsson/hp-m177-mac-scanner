//! Every branch of the shipped `scan()` engine that a user can reach: the
//! WSD busy/fault paths, SOAP RetrieveImage payload variants, the eSCL job
//! path, and the eSCL → SOAP → WSD fallback chain.
//!
//! Devices are protocol-accurate fakes on 127.0.0.1. `Wire` is a real HTTP
//! transport that maps the ports the scan engine dials (the device port,
//! 8289, 3911) onto fakes, refuses unmapped ports without opening a socket,
//! and can replace single answers to inject one firmware quirk at a time.

use hp_m177::fake::{FakeDevice, FakeOptions};
use hp_m177::imagefmt;
use hp_m177::model::{ColorMode, DeviceRecord, JobProtocol, OutputFormat, ScanRequest, ScanSource};
use hp_m177::scan::{scan_with_progress, Progress};
use hp_m177::transport::{HttpRequest, HttpResponse, Method, Transport, UreqTransport};
use hp_m177::{scan, Error, Result};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SOAP: u16 = 8289;
const WSD: u16 = 3911;

type Forward<'a> = &'a dyn Fn(HttpRequest) -> Result<HttpResponse>;
type Hook = Box<dyn Fn(&HttpRequest, Forward) -> Result<HttpResponse> + Send + Sync>;

struct Wire {
    inner: UreqTransport,
    routes: Vec<(u16, u16)>,
    hook: Hook,
    log: Mutex<Vec<String>>,
}

impl Wire {
    fn new() -> Self {
        Self {
            inner: UreqTransport::default(),
            routes: Vec::new(),
            hook: Box::new(|req, fwd| fwd(req.clone())),
            log: Mutex::new(Vec::new()),
        }
    }

    /// Requests to `127.0.0.1:<port>` go to `fake`.
    fn route(mut self, port: u16, fake: &FakeDevice) -> Self {
        self.routes.push((port, fake.port()));
        self
    }

    fn hook(
        mut self,
        f: impl Fn(&HttpRequest, Forward) -> Result<HttpResponse> + Send + Sync + 'static,
    ) -> Self {
        self.hook = Box::new(f);
        self
    }

    /// `"<port> <op>"` for every request the engine sent, in order.
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn count(&self, port: u16, op: &str) -> usize {
        let want = format!("{port} {op}");
        self.log().iter().filter(|l| **l == want).count()
    }
}

fn port_of(url: &str) -> u16 {
    let rest = url.strip_prefix("http://127.0.0.1:").expect("loopback only");
    rest.split('/').next().unwrap().parse().unwrap()
}

/// Short operation name: `wsd:CreateScanJob`, `soap:RetrieveImage`, `GET /eSCL/...`.
fn op(req: &HttpRequest) -> String {
    if req.method == Method::Get {
        let path = req.url.splitn(4, '/').nth(3).unwrap_or("");
        return format!("GET /{path}");
    }
    let body = String::from_utf8_lossy(&req.body);
    let name = [
        "GetScannerElements",
        "CreateScanJob",
        "GetJobInfo",
        "RetrieveImage",
        "CancelJob",
        "GetActiveJobs",
        "ScanSettings",
    ]
    .into_iter()
    .find(|n| body.contains(n))
    .unwrap_or("?");
    let kind = if req.url.contains("/scanner") {
        "wsd"
    } else if req.url.contains("/eSCL") {
        "escl"
    } else {
        "soap"
    };
    format!("{kind}:{name}")
}

fn is(req: &HttpRequest, port: u16, what: &str) -> bool {
    port_of(&req.url) == port && op(req) == what
}

impl Transport for Wire {
    fn execute(&self, req: HttpRequest) -> Result<HttpResponse> {
        let port = port_of(&req.url);
        self.log.lock().unwrap().push(format!("{port} {}", op(&req)));
        let forward = |mut r: HttpRequest| -> Result<HttpResponse> {
            let p = port_of(&r.url);
            match self.routes.iter().find(|(from, _)| *from == p) {
                Some((_, to)) => {
                    r.url = r.url.replacen(&format!(":{p}/"), &format!(":{to}/"), 1);
                    self.inner.execute(r)
                }
                None => Err(Error::Transport {
                    url: r.url,
                    detail: "Connection refused (nothing on this port)".into(),
                }),
            }
        };
        (self.hook)(&req, &forward)
    }
}

fn fake(opts: FakeOptions) -> FakeDevice {
    FakeDevice::start_with(opts).unwrap()
}

fn device(job: JobProtocol) -> DeviceRecord {
    DeviceRecord {
        id: "m177".into(),
        name: "M177fw".into(),
        host: "127.0.0.1".into(),
        job,
        has_escl_caps: true,
        has_platen: true,
        has_adf: true,
        uuid: None,
    }
}

fn req(source: ScanSource, color: ColorMode, format: OutputFormat) -> ScanRequest {
    ScanRequest {
        source,
        color,
        dpi: 100,
        format,
        output: None,
        region: None,
    }
}

fn platen_jpeg() -> ScanRequest {
    req(ScanSource::Platen, ColorMode::Color, OutputFormat::Jpeg)
}

fn adf_jpeg() -> ScanRequest {
    req(ScanSource::Adf, ColorMode::Color, OutputFormat::Jpeg)
}

fn ok(status: u16, ctype: &str, body: Vec<u8>) -> Result<HttpResponse> {
    Ok(HttpResponse {
        status,
        headers: vec![("Content-Type".into(), ctype.into())],
        body,
    })
}

fn http_err(req: &HttpRequest, status: u16, detail: &str) -> Result<HttpResponse> {
    Err(Error::Http {
        status,
        url: req.url.clone(),
        detail: detail.into(),
    })
}

fn red_jpeg() -> Vec<u8> {
    imagefmt::rgb_to_jpeg(&[200u8, 40, 40].repeat(64), 8, 8, 80).unwrap()
}

fn soap_fault(text: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Receiver</SOAP-ENV:Value></SOAP-ENV:Code><SOAP-ENV:Reason><SOAP-ENV:Text>{text}</SOAP-ENV:Text></SOAP-ENV:Reason></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
    )
}

/// Run one scan and collect the phases it reported.
fn phases_of(
    t: &dyn Transport,
    rec: &DeviceRecord,
    r: &ScanRequest,
) -> (Result<hp_m177::ScanOutput>, Vec<Progress>) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let out = scan_with_progress(t, rec, r, move |p| sink.borrow_mut().push(p));
    let phases = seen.borrow().clone();
    (out, phases)
}

// ---- WSD ---------------------------------------------------------------------

#[test]
fn wsd_refusal_without_a_listed_job_is_waited_out() {
    // Live: a copy job on the front panel holds the engine but never shows
    // up in GetActiveJobs; CreateScanJob says NotAcceptingJobs until it ends.
    let dev = fake(FakeOptions {
        wsd_not_accepting_creates: 2,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    let started = Instant::now();
    let (out, phases) = phases_of(&t, &device(JobProtocol::Wsd { port: dev.port() }), &platen_jpeg());
    let out = out.expect("scan must succeed once the scanner accepts jobs again");
    assert!(imagefmt::is_jpeg(&out.bytes));
    let waiting = phases.iter().position(|p| *p == Progress::WaitingForOtherJob);
    let scanning = phases.iter().position(|p| *p == Progress::Scanning);
    assert!(waiting.is_some() && waiting < scanning, "{phases:?}");
    assert_eq!(t.count(dev.port(), "wsd:CreateScanJob"), 3);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert!(dev.active_wsd_jobs().is_empty());
}

#[test]
fn lost_create_answer_cancels_the_job_the_device_made() {
    // The MFP registers the job the moment CreateScanJob arrives. If the
    // answer never reaches us, the job must still be cancelled.
    let dev = fake(FakeOptions::default());
    let t = Wire::new().route(dev.port(), &dev).hook(|req, fwd| {
        let res = fwd(req.clone());
        if op(req) == "wsd:CreateScanJob" {
            assert!(res.is_ok(), "device accepted the job");
            return Err(Error::Transport {
                url: req.url.clone(),
                detail: "connection reset by peer".into(),
            });
        }
        res
    });
    let err = scan(&t, &device(JobProtocol::Wsd { port: dev.port() }), &platen_jpeg()).unwrap_err();
    assert!(matches!(err, Error::Transport { .. }), "{err}");
    assert!(dev.active_wsd_jobs().is_empty(), "{:?}", dev.active_wsd_jobs());
    assert!(t.count(dev.port(), "wsd:CancelJob") >= 1, "{:?}", t.log());
}

#[test]
fn empty_feeder_on_wsd_is_adf_empty_and_leaves_no_job() {
    let dev = fake(FakeOptions {
        paper_in_adf: false,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    let err = scan(&t, &device(JobProtocol::Wsd { port: dev.port() }), &adf_jpeg()).unwrap_err();
    assert!(matches!(err, Error::AdfEmpty), "{err}");
    assert!(dev.active_wsd_jobs().is_empty());
}

#[test]
fn one_failed_wsd_retrieve_is_retried() {
    let dev = fake(FakeOptions {
        wsd_retrieve_faults: 1,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    let out = scan(&t, &device(JobProtocol::Wsd { port: dev.port() }), &platen_jpeg())
        .expect("a single server fault must be retried");
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "wsd:RetrieveImage"), 2);
    assert!(dev.active_wsd_jobs().is_empty());
}

#[test]
fn repeated_wsd_retrieve_faults_give_up_and_cancel() {
    let dev = fake(FakeOptions {
        wsd_retrieve_faults: 2,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    let err = scan(&t, &device(JobProtocol::Wsd { port: dev.port() }), &platen_jpeg()).unwrap_err();
    assert!(err.to_string().contains("WSD RetrieveImage failed"), "{err}");
    assert!(err.to_string().contains("ServerErrorInternalError"), "{err}");
    assert!(dev.active_wsd_jobs().is_empty(), "{:?}", dev.active_wsd_jobs());
}

#[test]
fn platen_no_images_fault_is_retried_not_adf_empty() {
    let dev = fake(FakeOptions::default());
    let t = Wire::new().route(dev.port(), &dev).hook(|req, fwd| {
        if op(req) == "wsd:RetrieveImage" {
            return http_err(req, 500, "<Fault>wscn:ClientErrorNoImagesAvailable</Fault>");
        }
        fwd(req.clone())
    });
    let err = scan(&t, &device(JobProtocol::Wsd { port: dev.port() }), &platen_jpeg()).unwrap_err();
    assert!(!matches!(err, Error::AdfEmpty), "platen is never 'ADF empty'");
    assert!(err.to_string().contains("WSD RetrieveImage failed"), "{err}");
    assert_eq!(t.count(dev.port(), "wsd:RetrieveImage"), 2);
    assert!(dev.active_wsd_jobs().is_empty());
}

// ---- SOAP RetrieveImage payloads -------------------------------------------

/// SOAP device whose RetrieveImage answer is replaced by `body`.
fn soap_retrieve_as(
    ctype: &'static str,
    body: impl Fn(Vec<u8>) -> Vec<u8> + Send + Sync + 'static,
) -> (FakeDevice, Wire, DeviceRecord) {
    let dev = fake(FakeOptions::default());
    let t = Wire::new().route(dev.port(), &dev).hook(move |req, fwd| {
        let res = fwd(req.clone())?;
        if op(req) == "soap:RetrieveImage" {
            return ok(200, ctype, body(res.body));
        }
        Ok(res)
    });
    let rec = device(JobProtocol::Soap { port: dev.port() });
    (dev, t, rec)
}

#[test]
fn soap_raw_jpeg_body_is_used_as_is() {
    let jpeg = red_jpeg();
    let want = jpeg.clone();
    let (_dev, t, rec) = soap_retrieve_as("image/jpeg", move |_| jpeg.clone());
    let out = scan(&t, &rec, &platen_jpeg()).unwrap();
    assert_eq!(out.bytes, want);
}

#[test]
fn soap_jpeg_after_an_xml_prefix_is_found() {
    let jpeg = red_jpeg();
    let want = jpeg.clone();
    let (_dev, t, rec) = soap_retrieve_as("text/xml", move |_| {
        let mut b = b"<?xml version=\"1.0\"?><RetrieveImageResponse/>\r\n".to_vec();
        b.extend_from_slice(&jpeg);
        b
    });
    let out = scan(&t, &rec, &platen_jpeg()).unwrap();
    assert_eq!(out.bytes, want);
}

#[test]
fn soap_dime_without_dime_content_type_is_still_decoded() {
    let (_dev, t, rec) = soap_retrieve_as("application/octet-stream", |dime| dime);
    let out = scan(&t, &rec, &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert!(t.log().iter().all(|l| !l.contains("wsd:CreateScanJob")), "{:?}", t.log());
}

#[test]
fn soap_fault_in_a_200_retrieve_falls_back_to_wsd() {
    let (dev, t, rec) =
        soap_retrieve_as("application/soap+xml", |_| soap_fault("Error 12").into_bytes());
    let out = scan(&t, &rec, &platen_jpeg()).expect("WSD must take over");
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "wsd:RetrieveImage"), 1, "{:?}", t.log());
}

#[test]
fn soap_garbage_payload_is_an_error_not_a_fallback() {
    let (dev, t, rec) = soap_retrieve_as("text/plain", |_| b"hello".to_vec());
    let err = scan(&t, &rec, &platen_jpeg()).unwrap_err();
    assert!(err.to_string().contains("DIME"), "{err}");
    assert_eq!(t.count(dev.port(), "wsd:CreateScanJob"), 0, "{:?}", t.log());
}

#[test]
fn soap_dime_with_a_non_image_payload_is_refused() {
    let (dev, t, rec) = soap_retrieve_as("application/dime", |_| {
        hp_m177::dime::wrap_soap_and_jpeg(hp_m177::soap::retrieve_image_soap_stub(), b"GIF89a not ours")
    });
    let err = scan(&t, &rec, &platen_jpeg()).unwrap_err();
    assert!(err.to_string().contains("neither JPEG, PDF, nor BMP"), "{err}");
    assert_eq!(t.count(dev.port(), "wsd:CreateScanJob"), 0, "{:?}", t.log());
}

#[test]
fn soap_pdf_payload_is_kept_for_pdf_and_refused_for_jpeg_and_tiff() {
    let pdf = imagefmt::jpeg_to_pdf_at_dpi(&red_jpeg(), 100).unwrap();
    let body = pdf.clone();
    let (_dev, t, rec) = soap_retrieve_as("application/pdf", move |_| body.clone());
    let out = scan(&t, &rec, &req(ScanSource::Platen, ColorMode::Color, OutputFormat::Pdf)).unwrap();
    assert_eq!(out.bytes, pdf, "a PDF from the device is passed through");
    let err = scan(&t, &rec, &platen_jpeg()).unwrap_err();
    assert!(err.to_string().contains("did not return a JPEG"), "{err}");
    let err = scan(&t, &rec, &req(ScanSource::Platen, ColorMode::Color, OutputFormat::Tiff)).unwrap_err();
    assert!(err.to_string().contains("cannot build TIFF"), "{err}");
}

#[test]
fn soap_lineart_and_tiff_outputs() {
    let dev = fake(FakeOptions::default());
    let t = Wire::new().route(dev.port(), &dev);
    let rec = device(JobProtocol::Soap { port: dev.port() });
    let out = scan(&t, &rec, &req(ScanSource::Platen, ColorMode::Lineart, OutputFormat::Jpeg)).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(out.color, ColorMode::Lineart);
    let out = scan(&t, &rec, &req(ScanSource::Platen, ColorMode::Gray, OutputFormat::Tiff)).unwrap();
    assert!(imagefmt::is_tiff(&out.bytes));
}

#[test]
fn soap_adf_keeps_pages_read_before_a_later_failure() {
    let dev = fake(FakeOptions {
        adf_pages: 3,
        ..FakeOptions::default()
    });
    let n = AtomicU32::new(0);
    let t = Wire::new().route(dev.port(), &dev).hook(move |req, fwd| {
        if op(req) == "soap:RetrieveImage" && n.fetch_add(1, Ordering::SeqCst) == 1 {
            return http_err(req, 500, "paper jam");
        }
        fwd(req.clone())
    });
    let out = scan(&t, &device(JobProtocol::Soap { port: dev.port() }), &adf_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "soap:RetrieveImage"), 2);
}

#[test]
fn soap_adf_stops_at_fifty_pages() {
    let dev = fake(FakeOptions {
        adf_pages: 60,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    scan(&t, &device(JobProtocol::Soap { port: dev.port() }), &adf_jpeg()).unwrap();
    assert_eq!(dev.retrieve_count(), 50);
}

#[test]
fn soap_empty_feeder_falls_to_wsd_which_reports_adf_empty() {
    let dev = fake(FakeOptions {
        paper_in_adf: false,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    let err = scan(&t, &device(JobProtocol::Soap { port: dev.port() }), &adf_jpeg()).unwrap_err();
    assert!(matches!(err, Error::AdfEmpty), "{err}");
    assert!(dev.active_wsd_jobs().is_empty());
}

// ---- SOAP CreateScanJob / GetJobInfo answers --------------------------------

/// SOAP device whose n-th CreateScanJob answer (0-based) is `answer(n, real)`.
fn soap_create_as(
    answer: impl Fn(u32, &HttpRequest, Result<HttpResponse>) -> Result<HttpResponse> + Send + Sync + 'static,
) -> (FakeDevice, Wire) {
    let dev = fake(FakeOptions::default());
    let n = AtomicU32::new(0);
    let t = Wire::new().route(dev.port(), &dev).hook(move |req, fwd| {
        let res = fwd(req.clone());
        if op(req) == "soap:CreateScanJob" {
            return answer(n.fetch_add(1, Ordering::SeqCst), req, res);
        }
        res
    });
    (dev, t)
}

fn junk() -> Result<HttpResponse> {
    ok(200, "text/xml", b"<junk/>".to_vec())
}

fn as_http_500(req: &HttpRequest, res: Result<HttpResponse>) -> Result<HttpResponse> {
    http_err(req, 500, &res.unwrap().text())
}

fn refused(req: &HttpRequest) -> Result<HttpResponse> {
    Err(Error::Transport {
        url: req.url.clone(),
        detail: "reset".into(),
    })
}

fn soap_create_case(
    answer: impl Fn(u32, &HttpRequest, Result<HttpResponse>) -> Result<HttpResponse> + Send + Sync + 'static,
    wsd_expected: bool,
) {
    let (dev, t) = soap_create_as(answer);
    let out = scan(&t, &device(JobProtocol::Soap { port: dev.port() }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    let used_wsd = t.count(dev.port(), "wsd:RetrieveImage") > 0;
    assert_eq!(used_wsd, wsd_expected, "{:?}", t.log());
}

#[test]
fn soap_create_job_in_an_http_500_body_is_accepted() {
    soap_create_case(|_, req, res| as_http_500(req, res), false);
}

#[test]
fn soap_create_unparseable_then_short_form_in_http_500_body() {
    soap_create_case(|n, req, res| if n == 0 { junk() } else { as_http_500(req, res) }, false);
}

#[test]
fn soap_create_unparseable_then_dropped_reports_the_first_answer() {
    // Current policy: "missing JobId" is not one of the WSD fallback
    // triggers, so the user sees why SOAP failed.
    let (dev, t) = soap_create_as(|n, req, _| if n == 0 { junk() } else { refused(req) });
    let err = scan(&t, &device(JobProtocol::Soap { port: dev.port() }), &platen_jpeg()).unwrap_err();
    assert!(err.to_string().contains("missing JobId"), "{err}");
    assert_eq!(t.count(dev.port(), "soap:CreateScanJob"), 2, "{:?}", t.log());
}

#[test]
fn soap_create_http_500_junk_then_short_form_ok() {
    soap_create_case(|n, req, res| if n == 0 { http_err(req, 500, "<junk/>") } else { res }, false);
}

#[test]
fn soap_create_http_500_junk_then_dropped_falls_back_to_wsd() {
    soap_create_case(|n, req, _| if n == 0 { http_err(req, 500, "<junk/>") } else { refused(req) }, true);
}

#[test]
fn soap_busy_create_is_retried() {
    let (dev, t) = soap_create_as(|n, req, res| {
        if n == 0 {
            http_err(req, 503, &soap_fault("Device busy"))
        } else {
            res
        }
    });
    let out = scan(&t, &device(JobProtocol::Soap { port: dev.port() }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "soap:CreateScanJob"), 2, "{:?}", t.log());
}

#[test]
fn soap_get_job_info_is_polled_until_the_image_is_ready() {
    let dev = fake(FakeOptions::default());
    let n = AtomicU32::new(0);
    let t = Wire::new().route(dev.port(), &dev).hook(move |req, fwd| {
        if op(req) == "soap:GetJobInfo" && n.fetch_add(1, Ordering::SeqCst) < 2 {
            return ok(
                200,
                "application/soap+xml",
                b"<Envelope><JobSummaryType><JobId>1</JobId><JobState>Pending</JobState><ScansCompleted>0</ScansCompleted></JobSummaryType></Envelope>".to_vec(),
            );
        }
        fwd(req.clone())
    });
    scan(&t, &device(JobProtocol::Soap { port: dev.port() }), &platen_jpeg()).unwrap();
    assert_eq!(t.count(dev.port(), "soap:GetJobInfo"), 3);
}

// ---- eSCL ScanJobs ------------------------------------------------------------

/// eSCL device: POST ScanJobs answers 201 with `location`; each NextDocument
/// GET is answered by `next(n)` (0-based). SOAP/WSD come from the fake.
fn escl_device(
    location: &'static str,
    next: impl Fn(u32, &HttpRequest) -> Result<HttpResponse> + Send + Sync + 'static,
) -> (FakeDevice, Wire, DeviceRecord) {
    let dev = fake(FakeOptions::default());
    let port = dev.port();
    let n = AtomicU32::new(0);
    let t = Wire::new().route(port, &dev).hook(move |req, fwd| {
        if req.method == Method::Post && req.url.ends_with("/eSCL/ScanJobs") {
            return Ok(HttpResponse {
                status: 201,
                headers: vec![(
                    "Location".into(),
                    location.replace("{port}", &port.to_string()),
                )],
                body: Vec::new(),
            });
        }
        if req.url.contains("NextDocument") {
            return next(n.fetch_add(1, Ordering::SeqCst), req);
        }
        fwd(req.clone())
    });
    let rec = device(JobProtocol::Escl { port });
    (dev, t, rec)
}

#[test]
fn escl_next_document_waits_through_503_and_404() {
    let jpeg = red_jpeg();
    let want = jpeg.clone();
    let (dev, t, rec) = escl_device("http://127.0.0.1:{port}/eSCL/ScanJobs/7/", move |n, req| match n {
        0 => http_err(req, 503, "busy"),
        1 => ok(503, "text/plain", Vec::new()),
        2 => ok(404, "text/plain", Vec::new()),
        3 => ok(200, "image/jpeg", Vec::new()),
        4 => ok(500, "text/plain", b"x".to_vec()),
        _ => ok(200, "image/jpeg", jpeg.clone()),
    });
    let out = scan(&t, &rec, &platen_jpeg()).unwrap();
    assert_eq!(out.bytes, want);
    let gets = format!("{} GET /eSCL/ScanJobs/7/NextDocument", dev.port());
    assert_eq!(t.log().iter().filter(|l| **l == gets).count(), 6, "{:?}", t.log());
}

#[test]
fn escl_location_naming_next_document_is_used_verbatim() {
    let (dev, t, rec) = escl_device("http://127.0.0.1:{port}/eSCL/ScanJobs/9/NextDocument", |_, _| {
        ok(200, "image/jpeg", red_jpeg())
    });
    scan(&t, &rec, &platen_jpeg()).unwrap();
    assert_eq!(t.count(dev.port(), "GET /eSCL/ScanJobs/9/NextDocument"), 1, "{:?}", t.log());
}

#[test]
fn escl_tiff_and_bmp_documents_become_tiff() {
    let tiff = imagefmt::jpeg_to_tiff(&red_jpeg(), 100).unwrap();
    let body = tiff.clone();
    let (_d, t, rec) = escl_device("http://127.0.0.1:{port}/eSCL/ScanJobs/1", move |_, _| {
        ok(200, "image/tiff", body.clone())
    });
    let tiff_req = req(ScanSource::Platen, ColorMode::Color, OutputFormat::Tiff);
    assert_eq!(scan(&t, &rec, &tiff_req).unwrap().bytes, tiff, "TIFF passes through");

    let (_d, t, rec) = escl_device("http://127.0.0.1:{port}/eSCL/ScanJobs/1", |_, _| {
        ok(200, "image/bmp", imagefmt::solid_bmp_bgra(4, 4, 0, 0, 255))
    });
    let out = scan(&t, &rec, &tiff_req).unwrap();
    assert!(imagefmt::is_tiff(&out.bytes));
}

#[test]
fn escl_wrong_document_type_is_reported_without_fallback() {
    let (dev, t, rec) = escl_device("http://127.0.0.1:{port}/eSCL/ScanJobs/1", |_, _| {
        ok(200, "image/png", b"\x89PNG not a jpeg".to_vec())
    });
    let err = scan(&t, &rec, &platen_jpeg()).unwrap_err();
    assert!(err.to_string().contains("did not return a JPEG"), "{err}");
    assert_eq!(t.count(dev.port(), "soap:CreateScanJob"), 0, "{:?}", t.log());
}

#[test]
fn escl_next_document_that_never_arrives_falls_back_to_soap() {
    let (dev, t, rec) = escl_device("http://127.0.0.1:{port}/eSCL/ScanJobs/1", |_, req| {
        refused(req)
    });
    let out = scan(&t, &rec, &platen_jpeg()).expect("SOAP takes over");
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "GET /eSCL/ScanJobs/1/NextDocument"), 40);
    assert_eq!(t.count(dev.port(), "soap:RetrieveImage"), 1);
}

#[test]
fn escl_scan_jobs_connection_error_falls_back_to_soap() {
    let dev = fake(FakeOptions::default());
    let t = Wire::new().route(dev.port(), &dev).hook(|req, fwd| {
        if op(req) == "escl:ScanSettings" {
            return refused(req);
        }
        fwd(req.clone())
    });
    let out = scan(&t, &device(JobProtocol::Escl { port: dev.port() }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "escl:ScanSettings"), 1, "{:?}", t.log());
    assert_eq!(t.count(dev.port(), "soap:RetrieveImage"), 1, "{:?}", t.log());
}

#[test]
fn escl_created_without_location_falls_back_to_soap() {
    // The fake's eSCL ScanJobs answers 201 with no Location header.
    let dev = fake(FakeOptions {
        escl_jobs: true,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    let out = scan(&t, &device(JobProtocol::Escl { port: dev.port() }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "soap:RetrieveImage"), 1, "{:?}", t.log());
}

// ---- eSCL → SOAP → WSD fallback chain --------------------------------------

/// eSCL port that 404s ScanJobs, faults SOAP CreateScanJob, and has no WSD.
fn dead_end() -> FakeDevice {
    fake(FakeOptions {
        soap_create_fault: true,
        wsd_service: false,
        ..FakeOptions::default()
    })
}

#[test]
fn escl_404_then_soap_fault_then_wsd_on_the_same_port() {
    let dev = fake(FakeOptions {
        soap_create_fault: true,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(dev.port(), &dev);
    let out = scan(&t, &device(JobProtocol::Escl { port: dev.port() }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(dev.port(), "wsd:RetrieveImage"), 1, "{:?}", t.log());
}

#[test]
fn escl_chain_reaches_soap_on_8289() {
    let e = dead_end();
    let s = fake(FakeOptions::default());
    let t = Wire::new().route(e.port(), &e).route(SOAP, &s);
    let out = scan(&t, &device(JobProtocol::Escl { port: e.port() }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(SOAP, "soap:RetrieveImage"), 1, "{:?}", t.log());
}

#[test]
fn escl_chain_reaches_wsd_on_3911() {
    let e = dead_end();
    let s = dead_end();
    let w = fake(FakeOptions::default());
    let t = Wire::new().route(e.port(), &e).route(SOAP, &s).route(WSD, &w);
    let out = scan(&t, &device(JobProtocol::Escl { port: e.port() }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(WSD, "wsd:RetrieveImage"), 1, "{:?}", t.log());
    assert!(w.active_wsd_jobs().is_empty());
}

#[test]
fn escl_chain_failure_names_every_protocol() {
    let e = dead_end();
    let s = dead_end();
    let t = Wire::new().route(e.port(), &e).route(SOAP, &s);
    let err = scan(&t, &device(JobProtocol::Escl { port: e.port() }), &platen_jpeg()).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("eSCL ScanJobs failed") && msg.contains("SOAP/WSD failed"), "{msg}");
}

#[test]
fn escl_chain_reports_a_hard_soap_error_on_8289() {
    let e = dead_end();
    let s = fake(FakeOptions::default());
    let t = Wire::new().route(e.port(), &e).route(SOAP, &s).hook(|req, fwd| {
        if is(req, SOAP, "soap:RetrieveImage") {
            return ok(200, "text/plain", b"hello".to_vec());
        }
        fwd(req.clone())
    });
    let err = scan(&t, &device(JobProtocol::Escl { port: e.port() }), &platen_jpeg()).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("eSCL ScanJobs failed") && msg.contains("SOAP failed"), "{msg}");
}

#[test]
fn escl_chain_skips_a_hard_soap_error_on_the_escl_port() {
    let e = fake(FakeOptions::default());
    let s = fake(FakeOptions::default());
    let port = e.port();
    let t = Wire::new().route(port, &e).route(SOAP, &s).hook(move |req, fwd| {
        if is(req, port, "soap:RetrieveImage") {
            return ok(200, "text/plain", b"hello".to_vec());
        }
        fwd(req.clone())
    });
    let out = scan(&t, &device(JobProtocol::Escl { port }), &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(SOAP, "soap:RetrieveImage"), 1, "{:?}", t.log());
}

#[test]
fn escl_on_8289_goes_straight_to_wsd_on_3911() {
    let e = dead_end();
    let w = fake(FakeOptions::default());
    let t = Wire::new().route(SOAP, &e).route(WSD, &w);
    let rec = device(JobProtocol::Escl { port: SOAP });
    let out = scan(&t, &rec, &platen_jpeg()).unwrap();
    assert!(imagefmt::is_jpeg(&out.bytes));
    assert_eq!(t.count(WSD, "wsd:RetrieveImage"), 1, "{:?}", t.log());

    let t = Wire::new().route(SOAP, &e);
    let err = scan(&t, &rec, &platen_jpeg()).unwrap_err();
    assert!(err.to_string().contains("SOAP/WSD failed"), "{err}");
}

// ---- SOAP → WSD on 3911 ---------------------------------------------------------

#[test]
fn soap_port_without_wsd_tries_3911_and_keeps_adf_empty() {
    let s = fake(FakeOptions {
        soap_create_fault: true,
        wsd_service: false,
        ..FakeOptions::default()
    });
    let w = fake(FakeOptions {
        paper_in_adf: false,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(s.port(), &s).route(WSD, &w);
    let err = scan(&t, &device(JobProtocol::Soap { port: s.port() }), &adf_jpeg()).unwrap_err();
    assert!(matches!(err, Error::AdfEmpty), "{err}");
    assert!(w.active_wsd_jobs().is_empty());
}

#[test]
fn soap_empty_adf_with_no_wsd_anywhere_is_adf_empty() {
    let s = fake(FakeOptions {
        paper_in_adf: false,
        wsd_service: false,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(s.port(), &s);
    let err = scan(&t, &device(JobProtocol::Soap { port: s.port() }), &adf_jpeg()).unwrap_err();
    assert!(matches!(err, Error::AdfEmpty), "{err}");
}

#[test]
fn soap_and_wsd_both_failing_names_both() {
    let s = dead_end();
    let t = Wire::new().route(s.port(), &s);
    let err = scan(&t, &device(JobProtocol::Soap { port: s.port() }), &platen_jpeg()).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains(&format!("SOAP on :{} failed", s.port())), "{msg}");
    assert!(msg.contains("WSD failed"), "{msg}");
}

// ---- Output and transport ------------------------------------------------------

fn scratch(tag: &str) -> std::path::PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("hp-m177-paths-{tag}-{n}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn write_output_reports_unwritable_destinations() {
    let dir = scratch("out");
    let out = hp_m177::ScanOutput {
        bytes: red_jpeg(),
        format: OutputFormat::Jpeg,
        source: ScanSource::Platen,
        color: ColorMode::Color,
        dpi: 100,
    };
    let file = dir.join("plain-file");
    std::fs::write(&file, b"x").unwrap();
    let under_file = file.join("scan.jpg");
    let err = hp_m177::scan::write_output(&out, &under_file).unwrap_err();
    assert!(matches!(err, Error::Output { .. }), "{err}");
    let err = hp_m177::scan::write_output(&out, &dir).unwrap_err();
    assert!(matches!(err, Error::Output { .. }), "a directory is not a file: {err}");
    let ok = hp_m177::scan::write_output(&out, &dir.join("new/scan.jpg")).unwrap();
    assert_eq!(std::fs::read(ok).unwrap(), out.bytes);
}

#[test]
fn delete_requests_are_sent_as_delete() {
    let dev = fake(FakeOptions::default());
    let r = HttpRequest {
        method: Method::Delete,
        url: format!("http://127.0.0.1:{}/eSCL/ScanJobs/1", dev.port()),
        headers: Vec::new(),
        body: Vec::new(),
        timeout: Some(Duration::from_secs(5)),
    };
    let err = UreqTransport::default().execute(r).unwrap_err();
    assert!(matches!(err, Error::Http { status: 404, .. }), "{err}");
    assert!(dev.request_log().iter().any(|l| l.starts_with("Delete /eSCL/ScanJobs/1")), "{:?}", dev.request_log());
}

#[test]
fn trace_logs_every_call_with_its_outcome() {
    let dev = fake(FakeOptions {
        soap_create_fault: true,
        ..FakeOptions::default()
    });
    let home = scratch("trace");
    let mut store = hp_m177::Store::open(&home).unwrap();
    let mut rec = device(JobProtocol::Soap { port: dev.port() });
    rec.host = dev.host();
    store.upsert(rec).unwrap();
    for level in ["1", "2"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_hp-m177"))
            .env("HP_M177_HOME", &home)
            .env("HP_M177_TRACE", level)
            .args(["scan", "--dpi", "100", "--output"])
            .arg(home.join(format!("t{level}.jpg")))
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        let traces: Vec<&str> = err.lines().filter(|l| l.starts_with("[trace]")).collect();
        assert!(traces.iter().any(|l| l.contains("POST") && l.contains("CreateScanJob")), "{err}");
        let create_err = traces
            .iter()
            .find(|l| l.contains("CreateScanJob") && l.contains("-> ERR HTTP 500"))
            .unwrap_or_else(|| panic!("{err}"));
        // Level 1 keeps lines short; level 2 shows the whole fault body.
        assert_eq!(create_err.contains("Error 4"), level == "2", "{create_err}");
        assert!(traces.iter().any(|l| l.contains("RetrieveImage") && l.contains("-> 200")), "{err}");
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_hp-m177"))
        .env("HP_M177_HOME", &home)
        .env("HP_M177_TRACE", "0")
        .args(["scan", "--dpi", "100", "--output"])
        .arg(home.join("t0.jpg"))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("[trace]"));
}

// ---- Scanner not reachable yet -------------------------------------------------

/// Connects to 3911 time out (no SYN-ACK) for a while, e.g. while the Mac's
/// network or the scanner is still coming up, then succeed.
#[test]
fn unreachable_wsd_port_is_waited_for_instead_of_failing_the_scan() {
    let s = fake(FakeOptions {
        soap_create_fault: true,
        wsd_service: false,
        ..FakeOptions::default()
    });
    let w = fake(FakeOptions::default());
    let asleep = AtomicU32::new(5);
    let t = Wire::new().route(SOAP, &s).route(WSD, &w).hook(move |req, fwd| {
        if port_of(&req.url) == WSD
            && asleep
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        {
            return Err(Error::Transport {
                url: req.url.clone(),
                detail: format!("{}: Connection Failed: Connect error: connection timed out", req.url),
            });
        }
        fwd(req.clone())
    });
    let (out, phases) = phases_of(&t, &device(JobProtocol::Soap { port: SOAP }), &platen_jpeg());
    let out = out.expect("a scanner that becomes reachable must still scan");
    assert!(imagefmt::is_jpeg(&out.bytes));
    let warm = phases.iter().position(|p| *p == Progress::WarmingUp).expect("warming-up while it wakes");
    let scanning = phases.iter().position(|p| *p == Progress::Scanning).unwrap();
    assert!(warm < scanning, "{phases:?}");
    assert!(w.active_wsd_jobs().is_empty());
}

#[test]
fn refused_wsd_port_fails_fast() {
    let s = fake(FakeOptions {
        soap_create_fault: true,
        wsd_service: false,
        ..FakeOptions::default()
    });
    let t = Wire::new().route(SOAP, &s);
    let started = Instant::now();
    let err = scan(&t, &device(JobProtocol::Soap { port: SOAP }), &platen_jpeg()).unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}: {err}", started.elapsed());
}
