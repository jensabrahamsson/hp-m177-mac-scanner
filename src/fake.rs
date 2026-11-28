//! Protocol-accurate fake M177fw: SOAP on one port (GetScannerElements,
//! CreateScanJob, GetJobInfo, RetrieveImage + DIME) and optional eSCL
//! capabilities that 404 ScanJobs, matching the live firmware.

use crate::dime;
use crate::error::Result;
use crate::imagefmt;
use crate::model::{ColorMode, ScanRequest, DEFAULT_SOAP_PORT};
use crate::soap;
use crate::xmlutil::first_text;
use std::io::Cursor;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;
use tiny_http::{Header, Method, Response, Server, StatusCode};

#[derive(Debug, Clone, Default)]
pub struct FakeState {
    pub create_job_bodies: Vec<String>,
    pub last_create_job_xml: String,
    pub last_wsd_create_xml: String,
    pub last_retrieve_xml: String,
    pub requests: Vec<String>,
    pub job_counter: u32,
    pub adf_pages_remaining: u32,
    pub paper_in_adf: bool,
    pub busy_creates_seen: u32,
    pub wsd_refused_creates: u32,
    pub wsd_faulted_retrieves: u32,
    pub retrieve_count: u32,
    /// WSD jobs the device still holds (created, not yet retrieved or cancelled).
    pub wsd_jobs: Vec<FakeWsdJob>,
}

/// One entry of the live `GetActiveJobs` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeWsdJob {
    pub id: u32,
    pub user: String,
    /// ADF jobs stay open after a page until NoImagesAvailable or CancelJob.
    pub adf: bool,
    pub pages_sent: u32,
    /// `ColorProcessing` exactly as the ticket spelled it.
    pub color: String,
    /// `Resolution/Width` from the ticket.
    pub dpi: u32,
}

#[derive(Clone)]
pub struct FakeDevice {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<FakeState>>,
}

impl FakeDevice {
    pub fn start() -> Result<Self> {
        Self::start_with(FakeOptions::default())
    }

    pub fn start_with(opts: FakeOptions) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let state = Arc::new(Mutex::new(FakeState {
            paper_in_adf: opts.paper_in_adf,
            adf_pages_remaining: if opts.paper_in_adf { opts.adf_pages } else { 0 },
            wsd_jobs: opts
                .pending_wsd_jobs
                .iter()
                .enumerate()
                .map(|(i, user)| FakeWsdJob {
                    id: 900 + i as u32,
                    user: user.clone(),
                    adf: false,
                    pages_sent: 0,
                    color: "RGB24".into(),
                    dpi: 300,
                })
                .collect(),
            job_counter: 100,
            ..FakeState::default()
        }));
        let server = Server::from_listener(listener, None).map_err(|e| {
            crate::error::Error::msg(format!("fake device listen: {e}"))
        })?;
        let st = state.clone();
        thread::Builder::new()
            .name("hp-m177-fake".into())
            .spawn(move || run_server(server, st, opts))
            .map_err(|e| crate::error::Error::msg(format!("fake device thread: {e}")))?;
        Ok(Self { addr, state })
    }

    pub fn host(&self) -> String {
        self.addr.ip().to_string()
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn last_create_job_xml(&self) -> String {
        self.state.lock().unwrap().last_create_job_xml.clone()
    }

    pub fn last_ticket(&self) -> Option<ScanRequest> {
        soap::parse_job_ticket(&self.last_create_job_xml())
    }

    pub fn last_wsd_create_xml(&self) -> String {
        self.state.lock().unwrap().last_wsd_create_xml.clone()
    }

    pub fn request_log(&self) -> Vec<String> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn set_paper_in_adf(&self, loaded: bool) {
        self.state.lock().unwrap().paper_in_adf = loaded;
    }

    /// WSD jobs the fake device is still holding.
    pub fn active_wsd_jobs(&self) -> Vec<FakeWsdJob> {
        self.state.lock().unwrap().wsd_jobs.clone()
    }

    pub fn retrieve_count(&self) -> u32 {
        self.state.lock().unwrap().retrieve_count
    }
}

#[derive(Debug, Clone)]
pub struct FakeOptions {
    pub paper_in_adf: bool,
    pub adf_pages: u32,
    pub escl_caps: bool,
    pub escl_jobs: bool,
    /// SOAP CreateScanJob returns Error 4; WSD /scanner still works.
    pub soap_create_fault: bool,
    /// GetJobInfo returns a SOAP fault (must not spin).
    pub get_job_info_fault: bool,
    /// SOAP RetrieveImage has no image bytes.
    pub retrieve_empty: bool,
    /// SOAP RetrieveImage returns HTTP 500 (must fall through to WSD).
    pub retrieve_http_error: bool,
    /// First N SOAP CreateScanJob calls return Error 13 (device busy).
    pub soap_busy_creates: u32,
    /// GetScannerElements does not answer (probe falls through to WSD).
    pub soap_dead: bool,
    /// Delay SOAP RetrieveImage so the eSCL facade can answer Status first.
    pub retrieve_delay_ms: u64,
    /// Hold GetJobInfo until the client times out.
    pub hang_get_job_info: bool,
    /// Hold SOAP RetrieveImage until the client times out.
    pub hang_retrieve: bool,
    /// Hold WSD RetrieveImage until the client times out.
    pub hang_wsd_retrieve: bool,
    /// WSD CreateScanJob answers only after this long (lamp warm-up and
    /// calibration). Like the live firmware, the job exists from the moment
    /// the request arrives, even if the client gives up waiting.
    pub wsd_create_delay_ms: u64,
    /// While a job is pending, a new WSD CreateScanJob is held this long and
    /// then answered with `ServerErrorNotAcceptingJobs` (live: ~10 s).
    pub wsd_blocked_create_ms: u64,
    /// Jobs already pending when the fake starts, as `JobOriginatingUserName`s.
    pub pending_wsd_jobs: Vec<String>,
    /// The first N WSD CreateScanJob calls are answered at once with
    /// `ServerErrorNotAcceptingJobs` although `GetActiveJobs` lists nothing
    /// (live: the MFP's own copy job or a front-panel scan holds the engine).
    pub wsd_not_accepting_creates: u32,
    /// The first N WSD RetrieveImage calls get an HTTP 500 server fault; the
    /// job stays pending, so a retry can still fetch the image.
    pub wsd_retrieve_faults: u32,
    /// `false`: no WSD scan service on this port. Every `/scanner` request
    /// gets the gSOAP fault the live SOAP port (8289) answers there.
    pub wsd_service: bool,
}

impl Default for FakeOptions {
    fn default() -> Self {
        Self {
            paper_in_adf: true,
            adf_pages: 1,
            escl_caps: true,
            escl_jobs: false,
            soap_create_fault: false,
            get_job_info_fault: false,
            retrieve_empty: false,
            retrieve_http_error: false,
            soap_busy_creates: 0,
            soap_dead: false,
            retrieve_delay_ms: 0,
            hang_get_job_info: false,
            hang_retrieve: false,
            hang_wsd_retrieve: false,
            wsd_create_delay_ms: 0,
            wsd_blocked_create_ms: 10_000,
            pending_wsd_jobs: Vec::new(),
            wsd_not_accepting_creates: 0,
            wsd_retrieve_faults: 0,
            wsd_service: true,
        }
    }
}

fn run_server(server: Server, state: Arc<Mutex<FakeState>>, opts: FakeOptions) {
    loop {
        let mut req = match server.recv() {
            Ok(r) => r,
            Err(_) => break,
        };
        let mut body = Vec::new();
        let _ = std::io::Read::read_to_end(req.as_reader(), &mut body);
        let text = String::from_utf8_lossy(&body).into_owned();
        let url = req.url().to_string();
        let method = req.method().clone();
        {
            let mut st = state.lock().unwrap();
            st.requests
                .push(format!("{method:?} {url} {}", preview(&text)));
        }
        let hang = (opts.hang_get_job_info && text.contains("GetJobInfo"))
            || (opts.hang_retrieve && text.contains("RetrieveImage") && !url.contains("/scanner") && !text.contains("wdp/scan"))
            || (opts.hang_wsd_retrieve && text.contains("RetrieveImage") && (url.contains("/scanner") || text.contains("wdp/scan")));
        let is_wsd = (url.contains("/scanner") || text.contains("wdp/scan")) && opts.wsd_service;
        let delayed_wsd = if is_wsd && text.contains("CreateScanJob") {
            wsd_create_admission(&state, &opts, &text)
        } else {
            None
        };
        if let Some((delay, outcome)) = delayed_wsd {
            let state_h = state.clone();
            let opts_h = opts.clone();
            thread::spawn(move || {
                thread::sleep(delay);
                let (status, ctype, payload) = match outcome {
                    WsdAdmission::Accepted(id) => wsd_create_response(id),
                    WsdAdmission::NotAccepting => wsd_not_accepting(),
                };
                let _ = (&state_h, &opts_h);
                let mut response = Response::new(
                    StatusCode(status),
                    Vec::new(),
                    Cursor::new(payload),
                    None,
                    None,
                );
                if let Ok(h) = Header::from_bytes(b"Content-Type", ctype.as_bytes()) {
                    response = response.with_header(h);
                }
                let _ = req.respond(response);
            });
            continue;
        }
        if hang {
            let state_h = state.clone();
            let opts_h = opts.clone();
            thread::spawn(move || {
                thread::sleep(std::time::Duration::from_secs(120));
                let (status, ctype, payload) = handle(&method, &url, &text, &body, &state_h, &opts_h);
                let mut response = Response::new(
                    StatusCode(status),
                    Vec::new(),
                    Cursor::new(payload),
                    None,
                    None,
                );
                if let Ok(h) = Header::from_bytes(b"Content-Type", ctype.as_bytes()) {
                    response = response.with_header(h);
                }
                let _ = req.respond(response);
            });
            continue;
        }
        let (status, ctype, payload) = handle(&method, &url, &text, &body, &state, &opts);
        let mut response = Response::new(
            StatusCode(status),
            Vec::new(),
            Cursor::new(payload),
            None,
            None,
        );
        if let Ok(h) = Header::from_bytes(b"Content-Type", ctype.as_bytes()) {
            response = response.with_header(h);
        }
        let _ = req.respond(response);
    }
}

fn handle(
    method: &Method,
    url: &str,
    body: &str,
    _raw: &[u8],
    state: &Arc<Mutex<FakeState>>,
    opts: &FakeOptions,
) -> (u16, String, Vec<u8>) {
    if url.contains("/scanner") || body.contains("wdp/scan") {
        if !opts.wsd_service {
            return (500, "application/soap+xml; charset=utf-8".into(), gsoap_fault("Error 8"));
        }
        return handle_wsd(url, body, state, opts);
    }
    if url.starts_with("/eSCL/ScannerCapabilities") && *method == Method::Get {
        if opts.escl_caps {
            return (
                200,
                "text/xml; charset=utf-8".into(),
                include_str!("../fixtures/live/escl-ScannerCapabilities.xml")
                    .as_bytes()
                    .to_vec(),
            );
        }
        return (404, "text/plain".into(), b"no".to_vec());
    }
    if url.starts_with("/eSCL/ScannerStatus") && *method == Method::Get {
        return (
            200,
            "text/xml; charset=utf-8".into(),
            include_str!("../fixtures/live/escl-ScannerStatus.xml")
                .as_bytes()
                .to_vec(),
        );
    }
    if url.starts_with("/eSCL/ScanJobs") {
        if opts.escl_jobs && *method == Method::Post {
            return (
                201,
                "text/xml".into(),
                b"<ok/>".to_vec(),
            );
        }
        return (404, "text/plain".into(), Vec::new());
    }
    if url.starts_with("/debug/last-job") {
        let xml = state.lock().unwrap().last_create_job_xml.clone();
        return (200, "text/xml; charset=utf-8".into(), xml.into_bytes());
    }

    // SOAP — the live device accepts every method as POST / 
    if body.contains("GetScannerElements") {
        if opts.soap_dead {
            return (500, "text/plain".into(), b"soap wedged".to_vec());
        }
        let mut xml = include_str!("../fixtures/live/soap-GetScannerElements.xml").to_string();
        let (paper, engine_busy) = {
            let st = state.lock().unwrap();
            (if st.paper_in_adf { "true" } else { "false" }, !st.wsd_jobs.is_empty())
        };
        xml = xml.replace(
            "<PaperInADF>false</PaperInADF>",
            &format!("<PaperInADF>{paper}</PaperInADF>"),
        );
        if engine_busy {
            // Live: SOAP and WSD share one scan engine.
            xml = xml.replace(
                "<ScannerState>Idle</ScannerState><ScannerStateReason>None</ScannerStateReason>",
                "<ScannerState>Processing</ScannerState><ScannerStateReason>Busy</ScannerStateReason>",
            );
        }
        return (202, "application/soap+xml; charset=utf-8".into(), xml.into_bytes());
    }
    if body.contains("CreateScanJob") {
        if opts.soap_busy_creates > 0 {
            let mut st = state.lock().unwrap();
            if st.busy_creates_seen < opts.soap_busy_creates {
                st.busy_creates_seen += 1;
                let fault = r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Reason><SOAP-ENV:Text>Error 13</SOAP-ENV:Text></SOAP-ENV:Reason></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
                return (
                    500,
                    "application/soap+xml; charset=utf-8".into(),
                    fault.as_bytes().to_vec(),
                );
            }
        }
        if opts.soap_create_fault {
            let fault = r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Sender</SOAP-ENV:Value></SOAP-ENV:Code><SOAP-ENV:Reason><SOAP-ENV:Text>Error 4</SOAP-ENV:Text></SOAP-ENV:Reason></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
            return (
                500,
                "application/soap+xml; charset=utf-8".into(),
                fault.as_bytes().to_vec(),
            );
        }
        let ticket = soap::parse_job_ticket(body);
        let mut st = state.lock().unwrap();
        st.last_create_job_xml = body.to_string();
        st.create_job_bodies.push(body.to_string());
        st.job_counter += 1;
        let id = st.job_counter;
        if let Some(t) = &ticket {
            if t.source == crate::model::ScanSource::Adf {
                st.adf_pages_remaining = if st.paper_in_adf { opts.adf_pages.max(1) } else { 0 };
            } else {
                st.adf_pages_remaining = 1;
            }
        }
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope" xmlns:wscn="http://tempuri.org/wscn.xsd">
<SOAP-ENV:Body><wscn:CreateScanJobResponseType>
<JobId>{id}</JobId><JobToken>tok-{id}</JobToken>
<DocumentFinalParameters>
<Format>jfif</Format>
<InputSource>{src}</InputSource>
<MediaSides><MediaFront>
<ColorProcessing>{color}</ColorProcessing>
<Resolution><Width>{dpi}</Width><Height>{dpi}</Height></Resolution>
</MediaFront></MediaSides>
</DocumentFinalParameters>
</wscn:CreateScanJobResponseType></SOAP-ENV:Body></SOAP-ENV:Envelope>"#,
            src = ticket
                .as_ref()
                .map(|t| t.source.soap_name())
                .unwrap_or("Platen"),
            color = ticket
                .as_ref()
                .map(|t| t.color.soap_name())
                .unwrap_or("RGB24"),
            dpi = ticket.as_ref().map(|t| t.dpi).unwrap_or(300),
        );
        return (200, "application/soap+xml; charset=utf-8".into(), xml.into_bytes());
    }
    if body.contains("GetJobInfo") {
        if opts.get_job_info_fault {
            let fault = r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Sender</SOAP-ENV:Value></SOAP-ENV:Code><SOAP-ENV:Reason><SOAP-ENV:Text>GetJobInfo fault</SOAP-ENV:Text></SOAP-ENV:Reason></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
            return (
                200,
                "application/soap+xml; charset=utf-8".into(),
                fault.as_bytes().to_vec(),
            );
        }
        let id = first_text(body, "JobId")
            .or_else(|| first_text(body, "jobId"))
            .unwrap_or_else(|| "1".into());
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope">
<SOAP-ENV:Body><JobSummaryType>
<JobId>{id}</JobId><JobState>Processing</JobState><ScansCompleted>1</ScansCompleted>
</JobSummaryType></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
        );
        return (200, "application/soap+xml; charset=utf-8".into(), xml.into_bytes());
    }
    if body.contains("RetrieveImage") {
        if opts.retrieve_delay_ms > 0 {
            thread::sleep(std::time::Duration::from_millis(opts.retrieve_delay_ms));
        }
        if opts.retrieve_http_error {
            return (500, "text/plain".into(), b"retrieve failed".to_vec());
        }
        let mut st = state.lock().unwrap();
        st.last_retrieve_xml = body.to_string();
        st.retrieve_count += 1;
        if st.adf_pages_remaining == 0 {
            let fault = r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope">
<SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Sender</SOAP-ENV:Value>
<SOAP-ENV:Subcode><SOAP-ENV:Value>wscn:ClientErrorNoImagesAvailable</SOAP-ENV:Value></SOAP-ENV:Subcode>
</SOAP-ENV:Code><SOAP-ENV:Reason><SOAP-ENV:Text>no images</SOAP-ENV:Text></SOAP-ENV:Reason>
</SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;
            return (
                400,
                "application/soap+xml; charset=utf-8".into(),
                fault.as_bytes().to_vec(),
            );
        }
        st.adf_pages_remaining = st.adf_pages_remaining.saturating_sub(1);
        if opts.retrieve_empty {
            return (
                200,
                "application/dime".into(),
                dime::wrap_soap_and_jpeg(soap::retrieve_image_soap_stub(), b""),
            );
        }
        let ticket = soap::parse_job_ticket(&st.last_create_job_xml).unwrap_or_default();
        let mut rgb = vec![0u8; 8 * 8 * 3];
        for i in 0..64 {
            let (r, g, b) = match ticket.color {
                ColorMode::Color => (200, 40, 40),
                ColorMode::Gray => (160, 160, 160),
                ColorMode::Lineart => {
                    if i % 2 == 0 {
                        (0, 0, 0)
                    } else {
                        (255, 255, 255)
                    }
                }
            };
            rgb[i * 3] = r;
            rgb[i * 3 + 1] = g;
            rgb[i * 3 + 2] = b;
        }
        let jpeg = imagefmt::rgb_to_jpeg(&rgb, 8, 8, 80).unwrap_or_else(|_| {
            imagefmt::synthetic_jpeg(
                &format!("source={} color={} dpi={}", ticket.source, ticket.color, ticket.dpi),
                ticket.color,
            )
        });
        let dime_body = dime::wrap_soap_and_jpeg(soap::retrieve_image_soap_stub(), &jpeg);
        return (200, "application/dime".into(), dime_body);
    }
    if body.contains("CancelJob") {
        return (
            200,
            "application/soap+xml; charset=utf-8".into(),
            b"<ok/>".to_vec(),
        );
    }
    (
        404,
        "text/plain".into(),
        format!("unknown fake request {url}").into_bytes(),
    )
}

fn handle_wsd(
    url: &str,
    body: &str,
    state: &Arc<Mutex<FakeState>>,
    opts: &FakeOptions,
) -> (u16, String, Vec<u8>) {
    if body.contains("GetActiveJobs") {
        let st = state.lock().unwrap();
        let jobs: String = st
            .wsd_jobs
            .iter()
            .map(|j| {
                format!(
                    "<wscn:JobSummary><wscn:JobId>{id}</wscn:JobId><wscn:JobName>{user}</wscn:JobName><wscn:JobOriginatingUserName>{user}</wscn:JobOriginatingUserName><wscn:JobState>Pending</wscn:JobState><wscn:JobStateReasons><wscn:JobStateReason>None</wscn:JobStateReason></wscn:JobStateReasons><wscn:ScansCompleted>0</wscn:ScansCompleted></wscn:JobSummary>",
                    id = j.id,
                    user = j.user
                )
            })
            .collect();
        let xml = include_str!("../fixtures/live/wsd-GetActiveJobs-empty.xml")
            .replace("<wscn:ActiveJobs></wscn:ActiveJobs>", &format!("<wscn:ActiveJobs>{jobs}</wscn:ActiveJobs>"));
        return (200, "application/soap+xml; charset=utf-8".into(), xml.into_bytes());
    }
    if body.contains("CancelJobRequest") {
        let id: u32 = first_text(body, "JobId").and_then(|s| s.parse().ok()).unwrap_or(0);
        let mut st = state.lock().unwrap();
        let before = st.wsd_jobs.len();
        st.wsd_jobs.retain(|j| j.id != id);
        if st.wsd_jobs.len() == before {
            return (
                500,
                "application/soap+xml; charset=utf-8".into(),
                br#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Sender</SOAP-ENV:Value><SOAP-ENV:Subcode><SOAP-ENV:Value>wscn:ClientErrorJobIdNotFound</SOAP-ENV:Value></SOAP-ENV:Subcode></SOAP-ENV:Code></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#.to_vec(),
            );
        }
        return (
            200,
            "application/soap+xml; charset=utf-8".into(),
            include_bytes!("../fixtures/live/wsd-CancelJob.xml").to_vec(),
        );
    }
    if body.contains("RetrieveImage") {
        let id: u32 = first_text(body, "JobId").and_then(|s| s.parse().ok()).unwrap_or(0);
        let bmp = {
            let mut st = state.lock().unwrap();
            let Some(pos) = st.wsd_jobs.iter().position(|j| j.id == id) else {
                return (
                    500,
                    "application/soap+xml; charset=utf-8".into(),
                    br#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Sender</SOAP-ENV:Value><SOAP-ENV:Subcode><SOAP-ENV:Value>wscn:ClientErrorJobIdNotFound</SOAP-ENV:Value></SOAP-ENV:Subcode></SOAP-ENV:Code></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#.to_vec(),
                );
            };
            if st.wsd_faulted_retrieves < opts.wsd_retrieve_faults {
                st.wsd_faulted_retrieves += 1;
                return (500, "application/soap+xml; charset=utf-8".into(), gsoap_fault("ServerErrorInternalError"));
            }
            let paper = st.paper_in_adf;
            let job = &mut st.wsd_jobs[pos];
            // Live: an ADF job with nothing in the feeder has no first page.
            if job.adf && (job.pages_sent >= 1 || !paper) {
                st.wsd_jobs.remove(pos);
                return (
                    500,
                    "application/soap+xml; charset=utf-8".into(),
                    br#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Sender</SOAP-ENV:Value><SOAP-ENV:Subcode><SOAP-ENV:Value>wscn:ClientErrorNoImagesAvailable</SOAP-ENV:Value></SOAP-ENV:Subcode></SOAP-ENV:Code></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#.to_vec(),
                );
            }
            job.pages_sent += 1;
            let bmp = firmware_bmp(&job.color, job.dpi);
            if !job.adf {
                st.wsd_jobs.remove(pos);
            }
            bmp
        };
        let mtom = crate::wsd::wrap_bmp_mtom(&bmp);
        return (
            200,
            r#"multipart/related; type="application/xop+xml""#.into(),
            mtom,
        );
    }
    // Transfer Get / anything else: prove the service is alive.
    let xml = format!(
        r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing"><s:Header><wsa:Action>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:Action></s:Header><s:Body><Envelope/></s:Body></s:Envelope>"#
    );
    let _ = url;
    (
        200,
        "application/soap+xml; charset=utf-8".into(),
        xml.into_bytes(),
    )
}

fn resolution_width(body: &str) -> Option<u32> {
    let res = body.split("Resolution>").nth(1)?;
    first_text(res, "Width")?.trim().parse().ok()
}

/// A BMP shaped like the M177fw's WSD `dib` output (captured live): RGB24 is
/// 32-bit top-down; Grayscale8 is 8-bit with a 256-entry gray palette;
/// BlackAndWhite1 is 1-bit with a 2-entry palette although `biClrUsed` says
/// 256. Any other ColorProcessing spelling (e.g. `GrayScale8`) silently gives
/// the 1-bit form, and an unsupported resolution silently scans at 75 dpi.
/// Pixel size is the effective dpi / 25 wide (75 dpi -> 3 px), so tests can
/// tell which resolution the device really used.
pub fn firmware_bmp(color: &str, dpi: u32) -> Vec<u8> {
    let dpi = if [75, 150, 300, 600, 1200].contains(&dpi) { dpi } else { 75 };
    let w = dpi / 25;
    let h = w * 13 / 10;
    let bits: u16 = match color {
        "RGB24" => 32,
        "Grayscale8" => 8,
        _ => 1,
    };
    if bits == 32 {
        return crate::imagefmt::solid_bmp_bgra(w, h, 40, 80, 200);
    }
    let pal_entries: u32 = if bits == 8 { 256 } else { 2 };
    let row = ((w * bits as u32 + 31) / 32 * 4) as usize;
    let pixel_bytes = row * h as usize;
    let off = 14 + 40 + pal_entries * 4;
    let mut out = Vec::new();
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(off + pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&off.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2952u32.to_le_bytes());
    out.extend_from_slice(&2952u32.to_le_bytes());
    out.extend_from_slice(&256u32.to_le_bytes());
    out.extend_from_slice(&256u32.to_le_bytes());
    if bits == 8 {
        for i in 0..=255u8 {
            out.extend_from_slice(&[i, i, i, 0]);
        }
    } else {
        out.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]);
    }
    // Left half dark, right half light, so a decoder that misplaces the
    // pixel data produces a visibly different image.
    for _ in 0..h {
        let mut r = vec![0u8; row];
        for x in 0..w as usize {
            let light = x >= w as usize / 2;
            if bits == 8 {
                r[x] = if light { 0xe0 } else { 0x20 };
            } else if light {
                r[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&r);
    }
    out
}

enum WsdAdmission {
    Accepted(u32),
    NotAccepting,
}

/// Decide a WSD CreateScanJob the way the live M177fw does: a pending job
/// blocks new jobs (held ~10 s, then `ServerErrorNotAcceptingJobs`);
/// otherwise the job is registered immediately and answered after the
/// warm-up / calibration delay.
fn wsd_create_admission(
    state: &Arc<Mutex<FakeState>>,
    opts: &FakeOptions,
    body: &str,
) -> Option<(std::time::Duration, WsdAdmission)> {
    let ticket = soap::parse_job_ticket(body);
    let mut st = state.lock().unwrap();
    st.last_wsd_create_xml = body.to_string();
    st.last_create_job_xml = body.to_string();
    st.create_job_bodies.push(body.to_string());
    if st.wsd_refused_creates < opts.wsd_not_accepting_creates {
        st.wsd_refused_creates += 1;
        return Some((std::time::Duration::ZERO, WsdAdmission::NotAccepting));
    }
    if !st.wsd_jobs.is_empty() {
        return Some((
            std::time::Duration::from_millis(opts.wsd_blocked_create_ms),
            WsdAdmission::NotAccepting,
        ));
    }
    st.job_counter += 1;
    let id = st.job_counter;
    let adf = ticket.map_or(false, |t| t.source == crate::model::ScanSource::Adf);
    st.wsd_jobs.push(FakeWsdJob {
        id,
        user: first_text(body, "JobOriginatingUserName").unwrap_or_default(),
        adf,
        pages_sent: 0,
        color: first_text(body, "ColorProcessing").unwrap_or_default(),
        dpi: resolution_width(body).unwrap_or(300),
    });
    st.adf_pages_remaining = if !adf || st.paper_in_adf { 1 } else { 0 };
    Some((
        std::time::Duration::from_millis(opts.wsd_create_delay_ms),
        WsdAdmission::Accepted(id),
    ))
}

fn wsd_create_response(id: u32) -> (u16, String, Vec<u8>) {
    let xml = format!(
        r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope" xmlns:wscn="http://schemas.microsoft.com/windows/2006/08/wdp/scan"><SOAP-ENV:Body><wscn:CreateScanJobResponse><wscn:JobId>{id}</wscn:JobId><wscn:JobToken>tok-{id}</wscn:JobToken></wscn:CreateScanJobResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
    );
    (200, "application/soap+xml; charset=utf-8".into(), xml.into_bytes())
}

fn wsd_not_accepting() -> (u16, String, Vec<u8>) {
    (
        500,
        "application/soap+xml; charset=utf-8".into(),
        include_bytes!("../fixtures/live/wsd-CreateScanJob-NotAcceptingJobs.xml").to_vec(),
    )
}

/// SOAP 1.2 fault with `reason` as its text, in the firmware's layout.
fn gsoap_fault(reason: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><SOAP-ENV:Fault><SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Receiver</SOAP-ENV:Value></SOAP-ENV:Code><SOAP-ENV:Reason><SOAP-ENV:Text>{reason}</SOAP-ENV:Text></SOAP-ENV:Reason></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>"#
    )
    .into_bytes()
}

fn preview(s: &str) -> String {
    let t = s.replace('\n', " ");
    if t.len() > 80 {
        format!("{}…", &t[..80])
    } else {
        t
    }
}

/// Keep the SOAP default port documented for callers that speak to a real MFP.
#[allow(dead_code)]
pub const LIVE_SOAP_PORT: u16 = DEFAULT_SOAP_PORT;

// ColorMode is used by synthetic_jpeg.
#[allow(dead_code)]
fn _color_used() -> ColorMode {
    ColorMode::Color
}
