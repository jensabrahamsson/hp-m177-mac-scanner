//! Microsoft WSD Scan Service on TCP 3911.
//!
//! Live M177fw: `POST http://<host>:3911/scanner` with WS-Addressing.
//! Document format is `dib` only. RetrieveImage is MTOM/XOP with `image/bmp`.

use crate::error::{Error, Result};
use crate::imagefmt;
use crate::model::{ScanRequest, ScanSource};
use crate::transport::HttpRequest;
use std::time::Duration;
use uuid::Uuid;

pub const WSD_SCAN_NS: &str = "http://schemas.microsoft.com/windows/2006/08/wdp/scan";
pub const WSA_NS: &str = "http://schemas.xmlsoap.org/ws/2004/08/addressing";
pub const ACTION_CREATE: &str =
    "http://schemas.microsoft.com/windows/2006/08/wdp/scan/CreateScanJob";
pub const ACTION_RETRIEVE: &str =
    "http://schemas.microsoft.com/windows/2006/08/wdp/scan/RetrieveImage";
pub const ACTION_GET_ACTIVE_JOBS: &str =
    "http://schemas.microsoft.com/windows/2006/08/wdp/scan/GetActiveJobs";
pub const ACTION_CANCEL: &str = "http://schemas.microsoft.com/windows/2006/08/wdp/scan/CancelJob";
/// Prefix of `JobName` / `JobOriginatingUserName` on every job this client
/// creates. The full owner is `hp-m177/<machine>/<pid>` (the firmware keeps
/// the whole string); builds before that used plain `hp-m177`.
pub const JOB_OWNER: &str = "hp-m177";

/// Short, stable id for this Mac: a hash of its host name, so the name
/// itself never goes to the printer.
fn machine_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let name = std::process::Command::new("hostname")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        // FNV-1a: stable across Rust versions, unlike DefaultHasher.
        let mut h: u32 = 0x811c9dc5;
        for b in name.bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        format!("{h:08x}")
    })
}

/// Owner string for jobs created by process `pid` on this Mac.
pub fn job_owner_for_pid(pid: u32) -> String {
    format!("{JOB_OWNER}/{}/{pid}", machine_id())
}

/// Owner string for jobs this process creates.
pub fn job_owner() -> String {
    job_owner_for_pid(std::process::id())
}

fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map_or(true, |s| s.success())
}
pub const ACTION_TRANSFER_GET: &str = "http://schemas.xmlsoap.org/ws/2004/09/transfer/Get";

pub fn scanner_url(host: &str, port: u16) -> String {
    format!("http://{host}:{port}/scanner")
}

pub fn envelope(to: &str, action: &str, body: &str) -> String {
    let msgid = format!("urn:uuid:{}", Uuid::new_v4());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="{WSA_NS}" xmlns:sca="{WSD_SCAN_NS}">
<s:Header>
<a:Action s:mustUnderstand="1">{action}</a:Action>
<a:MessageID>{msgid}</a:MessageID>
<a:To s:mustUnderstand="1">{to}</a:To>
<a:ReplyTo><a:Address>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</a:Address></a:ReplyTo>
</s:Header>
<s:Body>{body}</s:Body>
</s:Envelope>"#
    )
}

pub fn transfer_get_xml(to: &str) -> String {
    envelope(to, ACTION_TRANSFER_GET, "")
}

/// Resolutions the M177fw offers over WSD (`PlatenResolutions`). Any other
/// value is accepted but silently scanned at 75 dpi.
pub const RESOLUTIONS: [u32; 5] = [75, 150, 300, 600, 1200];

/// The lowest WSD resolution that is at least `dpi`, so a request never
/// comes back coarser than asked for.
pub fn resolution_for(dpi: u32) -> u32 {
    RESOLUTIONS
        .iter()
        .copied()
        .find(|&r| r >= dpi)
        .unwrap_or(RESOLUTIONS[RESOLUTIONS.len() - 1])
}

pub fn create_scan_job_xml(to: &str, req: &ScanRequest) -> String {
    let source = req.source.soap_name();
    // WSD spells these like eSCL (`Grayscale8`, `BlackAndWhite1`). The SOAP
    // spellings are accepted but ignored: the page comes back 1-bit.
    let color = req.color.escl_name();
    let dpi = resolution_for(req.dpi);
    let (media_w, media_h) = req.media_size();
    let region = req.region_or_full();
    let images = match req.source {
        ScanSource::Platen => 1,
        ScanSource::Adf => 0,
    };
    let inner = format!(
        r#"<sca:CreateScanJobRequest><sca:ScanTicket>
<sca:JobDescription>
<sca:JobName>{owner}</sca:JobName>
<sca:JobOriginatingUserName>{owner}</sca:JobOriginatingUserName>
<sca:JobInformation>hp-m177</sca:JobInformation>
</sca:JobDescription>
<sca:DocumentParameters>
<sca:Format>dib</sca:Format>
<sca:ImagesToTransfer>{images}</sca:ImagesToTransfer>
<sca:ContentType>Photo</sca:ContentType>
<sca:InputSize><sca:InputMediaSize><sca:Width>{media_w}</sca:Width><sca:Height>{media_h}</sca:Height></sca:InputMediaSize></sca:InputSize>
<sca:InputSource>{source}</sca:InputSource>
<sca:MediaSides><sca:MediaFront>
<sca:ColorProcessing>{color}</sca:ColorProcessing>
<sca:Resolution><sca:Width>{dpi}</sca:Width><sca:Height>{dpi}</sca:Height></sca:Resolution>
<sca:ScanRegion>
<sca:ScanRegionXOffset>{rx}</sca:ScanRegionXOffset>
<sca:ScanRegionYOffset>{ry}</sca:ScanRegionYOffset>
<sca:ScanRegionWidth>{rw}</sca:ScanRegionWidth>
<sca:ScanRegionHeight>{rh}</sca:ScanRegionHeight>
</sca:ScanRegion>
</sca:MediaFront></sca:MediaSides>
</sca:DocumentParameters>
</sca:ScanTicket></sca:CreateScanJobRequest>"#,
        owner = job_owner(),
        rx = region.x,
        ry = region.y,
        rw = region.width,
        rh = region.height,
    );
    envelope(to, ACTION_CREATE, &inner)
}

pub fn retrieve_image_xml(to: &str, job_id: &str, token: &str) -> String {
    let inner = format!(
        r#"<sca:RetrieveImageRequest>
<sca:DocumentDescription><sca:DocumentName>IMAGE000.BMP</sca:DocumentName></sca:DocumentDescription>
<sca:JobId>{id}</sca:JobId>
<sca:JobToken>{token}</sca:JobToken>
</sca:RetrieveImageRequest>"#,
        id = xml_escape(job_id),
        token = xml_escape(token)
    );
    envelope(to, ACTION_RETRIEVE, &inner)
}

pub fn get_active_jobs_xml(to: &str) -> String {
    envelope(to, ACTION_GET_ACTIVE_JOBS, "<sca:GetActiveJobsRequest/>")
}

pub fn cancel_job_xml(to: &str, job_id: &str) -> String {
    let inner = format!(
        "<sca:CancelJobRequest><sca:JobId>{}</sca:JobId></sca:CancelJobRequest>",
        xml_escape(job_id)
    );
    envelope(to, ACTION_CANCEL, &inner)
}

/// A job the device is still holding (`GetActiveJobs` → `JobSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveJob {
    pub id: String,
    pub owner: String,
    pub state: String,
}

impl ActiveJob {
    /// True when this client created the job and its creator is gone, so
    /// nobody will ever retrieve it. Callers hold the in-process scan lock,
    /// so a job carrying our own pid is a leftover too. A job from a live
    /// hp-m177 process, another Mac, or another program is never "ours".
    pub fn is_abandoned_by_us(&self) -> bool {
        if self.owner == JOB_OWNER {
            return true;
        }
        let mut parts = self.owner.splitn(3, '/');
        let (Some(JOB_OWNER), Some(machine), Some(pid)) = (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        if machine != machine_id() {
            return false;
        }
        match pid.parse::<u32>() {
            Ok(p) if p == std::process::id() => true,
            Ok(p) => !process_alive(p),
            Err(_) => false,
        }
    }
}

pub fn parse_active_jobs(xml: &str) -> Vec<ActiveJob> {
    xml.split("JobSummary>")
        .filter(|chunk| chunk.contains("JobId>"))
        .filter_map(|chunk| {
            Some(ActiveJob {
                id: crate::xmlutil::first_text(chunk, "JobId")?,
                owner: crate::xmlutil::first_text(chunk, "JobOriginatingUserName")
                    .or_else(|| crate::xmlutil::first_text(chunk, "JobName"))
                    .unwrap_or_default(),
                state: crate::xmlutil::first_text(chunk, "JobState").unwrap_or_default(),
            })
        })
        .collect()
}

/// Live fault while another job holds the scan engine.
pub fn is_not_accepting_jobs(detail: &str) -> bool {
    detail.contains("NotAcceptingJobs")
}

pub fn content_type(action: &str) -> String {
    format!(r#"application/soap+xml; charset=utf-8; action="{action}""#)
}

pub fn request(url: &str, action: &str, xml: String, timeout: Duration) -> HttpRequest {
    HttpRequest::post(url, xml.into_bytes(), &content_type(action))
        .header("User-Agent", "WSDAPI")
        .with_timeout(timeout)
}

pub fn looks_alive(body: &[u8]) -> bool {
    let t = String::from_utf8_lossy(body);
    t.contains("Envelope") || t.contains("wsa:") || t.contains("Fault") || t.contains("wscn:")
}

/// Pull a BMP or JPEG out of a WSD RetrieveImage body (raw or MTOM/XOP).
pub fn extract_image(body: &[u8]) -> Result<Vec<u8>> {
    if imagefmt::is_jpeg(body) {
        return Ok(body.to_vec());
    }
    if imagefmt::is_bmp(body) {
        return clip_bmp(body);
    }
    if let Some(part) = mime_part(body, b"image/bmp")
        .or_else(|| mime_part(body, b"image/jpeg"))
        .or_else(|| mime_part(body, b"image/dib"))
    {
        if imagefmt::is_jpeg(&part) || part.starts_with(&[0xff, 0xd8]) {
            return Ok(part);
        }
        if imagefmt::is_bmp(&part) || imagefmt::is_dib(&part) {
            return clip_bmp(&part);
        }
    }
    if let Some(i) = find_sub(body, b"BM") {
        return clip_bmp(&body[i..]);
    }
    if let Some(i) = find_sub(body, &[0xff, 0xd8]) {
        return Ok(body[i..].to_vec());
    }
    Err(Error::protocol(
        "WSD RetrieveImage had no BMP or JPEG part",
    ))
}

/// MTOM/XOP body the live M177fw returns for RetrieveImage.
pub fn wrap_bmp_mtom(bmp: &[u8]) -> Vec<u8> {
    let boundary = b"==hp-m177-wsd";
    let mut out = Vec::new();
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary);
    out.extend_from_slice(b"\r\nContent-Type: application/xop+xml\r\n\r\n");
    out.extend_from_slice(br#"<?xml version="1.0"?><SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"><SOAP-ENV:Body><RetrieveImageResponse/></SOAP-ENV:Body></SOAP-ENV:Envelope>"#);
    out.extend_from_slice(b"\r\n--");
    out.extend_from_slice(boundary);
    out.extend_from_slice(b"\r\nContent-Type: image/bmp\r\n\r\n");
    out.extend_from_slice(bmp);
    out.extend_from_slice(b"\r\n--");
    out.extend_from_slice(boundary);
    out.extend_from_slice(b"--\r\n");
    out
}

fn clip_bmp(bytes: &[u8]) -> Result<Vec<u8>> {
    if imagefmt::is_dib(bytes) && !imagefmt::is_bmp(bytes) {
        return Ok(bytes.to_vec());
    }
    if bytes.len() < 6 || !bytes.starts_with(b"BM") {
        return Err(Error::protocol("truncated BMP"));
    }
    let size = u32::from_le_bytes(bytes[2..6].try_into().unwrap()) as usize;
    if size >= 54 && size <= bytes.len() {
        Ok(bytes[..size].to_vec())
    } else if bytes.len() >= 54 {
        Ok(bytes.to_vec())
    } else {
        Err(Error::protocol("truncated BMP"))
    }
}

fn mime_part(body: &[u8], content_type: &[u8]) -> Option<Vec<u8>> {
    let pos = find_sub(body, content_type)?;
    let rel = find_sub(&body[pos..], b"\r\n\r\n")?;
    let start = pos + rel + 4;
    let rest = body.get(start..)?;
    let end = find_sub(rest, b"\r\n--").unwrap_or(rest.len());
    Some(rest[..end].to_vec())
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColorMode, OutputFormat};

    #[test]
    fn create_job_xml_is_wsd_dib() {
        let req = ScanRequest {
            source: ScanSource::Platen,
            color: ColorMode::Color,
            dpi: 300,
            format: OutputFormat::Jpeg,
            output: None,
            region: None,
        };
        let xml = create_scan_job_xml("http://192.168.50.14:3911/scanner", &req);
        assert!(xml.contains("CreateScanJobRequest"));
        assert!(xml.contains("<sca:Format>dib</sca:Format>"));
        assert!(xml.contains(">Platen<"));
        assert!(xml.contains("RGB24"));
        assert!(xml.contains(">300<"));
        assert!(xml.contains(WSD_SCAN_NS));
        assert!(xml.contains(ACTION_CREATE));
    }

    #[test]
    fn live_active_jobs_fixtures_parse() {
        let pending = parse_active_jobs(include_str!("../fixtures/live/wsd-GetActiveJobs-pending.xml"));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "135");
        assert_eq!(pending[0].state, "Pending");
        assert!(pending[0].is_abandoned_by_us(), "legacy plain hp-m177 owner");
        let other_mac = ActiveJob {
            id: "1".into(),
            owner: "hp-m177/00000000/1".into(),
            state: "Pending".into(),
        };
        assert!(!other_mac.is_abandoned_by_us() || machine_id() == "00000000");
        assert!(parse_active_jobs(include_str!("../fixtures/live/wsd-GetActiveJobs-empty.xml")).is_empty());
        assert!(is_not_accepting_jobs(include_str!(
            "../fixtures/live/wsd-CreateScanJob-NotAcceptingJobs.xml"
        )));
    }

    #[test]
    fn extract_mtom_bmp_uses_bfsize() {
        let bmp = crate::imagefmt::solid_bmp_bgra(2, 2, 0, 0, 255);
        let mut body = Vec::new();
        body.extend_from_slice(b"--==bound\r\nContent-Type: application/xop+xml\r\n\r\n<SOAP/>\r\n--==bound\r\nContent-Type: image/bmp\r\n\r\n");
        body.extend_from_slice(&bmp);
        body.extend_from_slice(b"\r\n--==bound--\r\n");
        let got = extract_image(&body).unwrap();
        assert!(imagefmt::is_bmp(&got));
        assert_eq!(got, bmp);
        let jpeg = imagefmt::raster_to_jpeg(&got).unwrap();
        assert!(imagefmt::is_jpeg(&jpeg));
    }

    #[test]
    fn live_wsd_retrieve_mtom_decodes_to_bmp() {
        let raw = include_bytes!("../fixtures/live/wsd-RetrieveImage.mtom");
        let bmp = extract_image(raw).expect("shipped WSD extractor on live MTOM");
        assert!(
            imagefmt::is_bmp(&bmp) || imagefmt::is_dib(&bmp),
            "live WSD retrieve must yield BMP/DIB, len={}",
            bmp.len()
        );
        let jpeg = imagefmt::raster_to_jpeg(&bmp).expect("BMP to JPEG");
        assert!(imagefmt::is_jpeg(&jpeg));
    }

    fn jpeg() -> Vec<u8> {
        imagefmt::rgb_to_jpeg(&[10u8, 20, 30].repeat(4), 2, 2, 80).unwrap()
    }

    #[test]
    fn extract_handles_every_body_shape_firmware_sends() {
        let bmp = imagefmt::solid_bmp_bgra(2, 2, 0, 0, 255);
        // Raw bodies.
        assert_eq!(extract_image(&jpeg()).unwrap(), jpeg());
        let mut padded = bmp.clone();
        padded.extend_from_slice(b"\r\n--trailer--");
        assert_eq!(extract_image(&padded).unwrap(), bmp, "bfSize clips the trailer");
        // MTOM part carrying a JPEG.
        let mut mtom = b"--b\r\nContent-Type: image/jpeg\r\n\r\n".to_vec();
        mtom.extend_from_slice(&jpeg());
        mtom.extend_from_slice(b"\r\n--b--");
        assert_eq!(extract_image(&mtom).unwrap(), jpeg());
        // No part headers: find the BMP or JPEG magic in the body.
        let mut bare = b"<xml/>".to_vec();
        bare.extend_from_slice(&bmp);
        assert_eq!(extract_image(&bare).unwrap(), bmp);
        let mut bare = b"<xml/>".to_vec();
        bare.extend_from_slice(&jpeg());
        assert_eq!(extract_image(&bare).unwrap(), jpeg());
        let err = extract_image(b"<Envelope>no image</Envelope>").unwrap_err();
        assert!(err.to_string().contains("no BMP or JPEG"), "{err}");
    }

    #[test]
    fn clip_bmp_rejects_truncated_and_keeps_headerless_dib() {
        let bmp = imagefmt::solid_bmp_bgra(2, 2, 0, 0, 255);
        let dib = bmp[14..].to_vec();
        assert!(imagefmt::is_dib(&dib));
        assert_eq!(clip_bmp(&dib).unwrap(), dib);
        assert!(clip_bmp(b"BM\x01").is_err());
        assert!(clip_bmp(b"BM\x00\x00\x00\x00").is_err(), "bfSize 0 and < 54 bytes");
        // bfSize larger than what arrived: keep what we have.
        let mut short = bmp.clone();
        short[2..6].copy_from_slice(&10_000u32.to_le_bytes());
        assert_eq!(clip_bmp(&short).unwrap(), short);
    }

    #[test]
    fn owner_with_a_non_numeric_pid_is_not_ours() {
        let job = ActiveJob {
            id: "1".into(),
            owner: format!("{JOB_OWNER}/{}/not-a-pid", machine_id()),
            state: "Pending".into(),
        };
        assert!(!job.is_abandoned_by_us());
        let ours = ActiveJob {
            owner: job_owner(),
            ..job.clone()
        };
        assert!(ours.is_abandoned_by_us(), "own pid under the scan lock is a leftover");
        let other_program = ActiveJob {
            owner: "OFFICE-PC".into(),
            ..job
        };
        assert!(!other_program.is_abandoned_by_us());
    }
}
