use crate::error::{Error, Result};
use crate::escl;
use crate::model::{
    JobProtocol, ProbeResult, DEFAULT_ESCL_PORT, DEFAULT_SOAP_PORT, DEFAULT_WSD_PORT, PRODUCT_NAME,
};
use crate::soap;
use crate::transport::{HttpRequest, Transport};
use crate::wsd;
use std::time::Duration;

/// Probe eSCL capabilities/jobs and the HP SOAP scanner API.
///
/// On the live M177fw: GET /eSCL/ScannerCapabilities is 200, POST
/// /eSCL/ScanJobs is 404, and POST GetScannerElements to :8289 succeeds.
pub fn probe_host(transport: &dyn Transport, host: &str) -> Result<ProbeResult> {
    probe_host_ports(transport, host, DEFAULT_SOAP_PORT, DEFAULT_ESCL_PORT)
}

pub fn probe_host_ports(
    transport: &dyn Transport,
    host: &str,
    soap_port: u16,
    escl_port: u16,
) -> Result<ProbeResult> {
    let host = strip_scheme(host);
    let mut name = String::new();
    let mut escl_caps = false;
    let mut escl_jobs = false;

    for port in [escl_port, 80, 8080] {
        let url = format!("http://{host}:{port}/eSCL/ScannerCapabilities");
        if let Ok(resp) = transport.get(&url) {
            if resp.is_success() {
                let text = resp.text();
                if escl::looks_like_capabilities(&text) {
                    escl_caps = true;
                    if let Some(model) = crate::xmlutil::first_text(&text, "MakeAndModel") {
                        let t = model.trim();
                        if !t.is_empty() {
                            name = t.to_string();
                        }
                    }
                    escl_jobs = escl_jobs_available(transport, &host, port);
                    break;
                }
            }
        }
        if port == escl_port {
            continue;
        }
    }

    let soap = match soap_caps(transport, &host, soap_port) {
        Ok(c) => Some(c),
        Err(_) => None,
    };
    if name.is_empty() {
        if let Some(model) = soap.as_ref().and_then(|c| c.make_and_model.clone()) {
            name = model;
        }
    }
    if name.is_empty() {
        name = PRODUCT_NAME.to_string();
    }

    let wsd_port = if wsd_alive(transport, &host, soap_port) {
        soap_port
    } else {
        DEFAULT_WSD_PORT
    };
    let wsd_ok = wsd_alive(transport, &host, wsd_port);

    let preferred = if escl_jobs {
        Some(JobProtocol::Escl { port: escl_port })
    } else if soap.is_some() {
        Some(JobProtocol::Soap { port: soap_port })
    } else if wsd_ok {
        Some(JobProtocol::Wsd { port: wsd_port })
    } else if escl_caps {
        Some(JobProtocol::Wsd { port: wsd_port })
    } else {
        None
    };

    Ok(ProbeResult {
        host,
        name,
        soap,
        escl_caps,
        escl_jobs,
        preferred,
    })
}

fn soap_caps(
    transport: &dyn Transport,
    host: &str,
    port: u16,
) -> Result<crate::model::SoapCapabilities> {
    let url = format!("http://{host}:{port}/");
    let xml = soap::get_scanner_elements_xml();
    let req = HttpRequest::post(&url, xml.into_bytes(), soap::SOAP_CONTENT_TYPE)
        .with_timeout(Duration::from_secs(4));
    let resp = match transport.execute(req) {
        Ok(r) => r,
        Err(Error::Http { detail, .. }) => {
            return soap::parse_capabilities(&detail);
        }
        Err(e) => return Err(e),
    };
    soap::parse_capabilities(&resp.text())
}

fn wsd_alive(transport: &dyn Transport, host: &str, port: u16) -> bool {
    let url = wsd::scanner_url(host, port);
    let xml = wsd::transfer_get_xml(&url);
    let req = wsd::request(&url, wsd::ACTION_TRANSFER_GET, xml, Duration::from_secs(4));
    match transport.execute(req) {
        Ok(r) => wsd::looks_alive(&r.body),
        Err(Error::Http { detail, .. }) => wsd::looks_alive(detail.as_bytes()),
        Err(_) => false,
    }
}

/// We must not POST a real ScanJobs during probe (that would start a scan).
/// Treat jobs as available only when GET /eSCL/ScanJobs is not 404, or the
/// firmware serves a NextDocument-style resource listing. The live M177fw
/// returns 404 here.
fn escl_jobs_available(transport: &dyn Transport, host: &str, port: u16) -> bool {
    let url = format!("http://{host}:{port}/eSCL/ScanJobs");
    match transport.get(&url) {
        Ok(r) => r.status != 404,
        Err(crate::error::Error::Http { status, .. }) => status != 404,
        Err(_) => false,
    }
}

fn strip_scheme(host: &str) -> String {
    let h = host
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    h.split('/').next().unwrap_or(h).trim_end_matches('/').to_string()
}

/// Split `host`, `host:port`, or `http://host:port/` into (host, optional port).
pub fn split_host_port(input: &str, default_port: u16) -> (String, u16) {
    let cleaned = strip_scheme(input);
    if let Some((h, p)) = cleaned.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (cleaned, default_port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeDevice;
    use crate::transport::UreqTransport;

    #[test]
    fn probe_fake_m177_uses_escl_make_and_model_and_soap_jobs() {
        let fake = FakeDevice::start().unwrap();
        let t = UreqTransport::default();
        let p = probe_host_ports(&t, &fake.host(), fake.port(), fake.port()).unwrap();
        assert!(
            p.name.contains("M177fw"),
            "validated M177fw caps must keep the real product name, got {}",
            p.name
        );
        assert!(p.escl_caps);
        assert!(!p.escl_jobs, "live-like fake ScanJobs are 404");
        match p.preferred {
            Some(JobProtocol::Soap { port }) => assert_eq!(port, fake.port()),
            other => panic!("M177fw-like fake must prefer SOAP, got {other:?}"),
        }
    }

    use crate::transport::{FnTransport, HttpRequest, HttpResponse};

    const LIVE_CAPS: &str = include_str!("../fixtures/live/escl-ScannerCapabilities.xml");
    const LIVE_SOAP: &str = include_str!("../fixtures/live/soap-GetScannerElements.xml");
    const LIVE_WSD: &str = include_str!("../fixtures/live/wsd-GetActiveJobs-empty.xml");

    fn ok(body: &str) -> Result<HttpResponse> {
        Ok(HttpResponse {
            status: 200,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        })
    }

    fn http_err(req: &HttpRequest, status: u16, detail: &str) -> Result<HttpResponse> {
        Err(Error::Http {
            status,
            url: req.url.clone(),
            detail: detail.into(),
        })
    }

    fn refused(req: &HttpRequest) -> Result<HttpResponse> {
        Err(Error::Transport {
            url: req.url.clone(),
            detail: "connection refused".into(),
        })
    }

    fn is_wsd(req: &HttpRequest) -> bool {
        req.url.ends_with("/scanner")
    }

    fn is_soap(req: &HttpRequest) -> bool {
        req.method == crate::transport::Method::Post && !is_wsd(req)
    }

    #[test]
    fn probe_host_uses_default_ports_and_strips_scheme() {
        let seen = std::sync::Mutex::new(Vec::new());
        let t = FnTransport {
            f: |req: HttpRequest| {
                seen.lock().unwrap().push(req.url.clone());
                refused(&req)
            },
        };
        let p = probe_host(&t, " http://10.9.8.7/ignored/path ").unwrap();
        assert_eq!(p.host, "10.9.8.7");
        assert_eq!(p.name, PRODUCT_NAME, "nothing answered: fall back to the product name");
        assert_eq!(p.preferred, None);
        assert!(p.soap.is_none() && !p.escl_caps && !p.escl_jobs);
        let seen = seen.lock().unwrap();
        assert!(seen.contains(&"http://10.9.8.7:80/eSCL/ScannerCapabilities".to_string()));
        assert!(seen.contains(&"http://10.9.8.7:8080/eSCL/ScannerCapabilities".to_string()));
        assert!(seen.contains(&"http://10.9.8.7:8289/".to_string()));
        assert!(seen.contains(&"http://10.9.8.7:3911/scanner".to_string()));
        assert!(p.clone().into_device().is_err());
    }

    #[test]
    fn native_escl_jobs_win_over_soap() {
        let t = FnTransport {
            f: |req: HttpRequest| {
                if req.url.ends_with("/eSCL/ScannerCapabilities") {
                    ok(LIVE_CAPS)
                } else if req.url.ends_with("/eSCL/ScanJobs") {
                    // Some firmware answers GET ScanJobs with 405: jobs exist.
                    http_err(&req, 405, "method not allowed")
                } else if is_soap(&req) {
                    ok(LIVE_SOAP)
                } else {
                    refused(&req)
                }
            },
        };
        let p = probe_host_ports(&t, "h", 8289, 8080).unwrap();
        assert!(p.escl_caps && p.escl_jobs);
        assert_eq!(p.preferred, Some(JobProtocol::Escl { port: 8080 }));
        assert!(p.name.contains("M177fw"), "{}", p.name);
    }

    #[test]
    fn escl_jobs_probe_reads_status_and_transport_failures() {
        for (answer, expect) in [(200u16, true), (404, false)] {
            let t = FnTransport {
                f: move |req: HttpRequest| {
                    if req.url.ends_with("/eSCL/ScanJobs") {
                        Ok(HttpResponse {
                            status: answer,
                            headers: vec![],
                            body: vec![],
                        })
                    } else {
                        refused(&req)
                    }
                },
            };
            assert_eq!(escl_jobs_available(&t, "h", 80), expect, "status {answer}");
        }
        let t = FnTransport { f: |req: HttpRequest| http_err(&req, 404, "") };
        assert!(!escl_jobs_available(&t, "h", 80));
        let t = FnTransport { f: |req: HttpRequest| refused(&req) };
        assert!(!escl_jobs_available(&t, "h", 80));
    }

    #[test]
    fn soap_fault_bodies_still_yield_caps_and_wsd_faults_mean_alive() {
        // gSOAP answers with HTTP 500 but a full ScanElements body; the WSD
        // service is alive when it answers with a SOAP Fault.
        let soap_with_model = LIVE_SOAP.replace(
            "<ModelNumber>juntest123</ModelNumber>",
            "<MakeAndModel>HP LaserJet Pro MFP M176n</MakeAndModel>",
        );
        let t = FnTransport {
            f: move |req: HttpRequest| {
                if is_wsd(&req) {
                    http_err(&req, 500, LIVE_WSD)
                } else if is_soap(&req) {
                    http_err(&req, 500, &soap_with_model)
                } else {
                    http_err(&req, 404, "")
                }
            },
        };
        let p = probe_host_ports(&t, "h", 9000, 80).unwrap();
        assert!(!p.escl_caps);
        assert_eq!(p.name, "HP LaserJet Pro MFP M176n", "SOAP MakeAndModel names the device");
        assert_eq!(p.preferred, Some(JobProtocol::Soap { port: 9000 }));
        assert!(wsd_alive(&t, "h", 3911));
    }

    #[test]
    fn wsd_only_and_caps_only_hosts_pick_wsd() {
        // SOAP is wedged, WSD answers on 3911.
        let t = FnTransport {
            f: |req: HttpRequest| {
                if is_wsd(&req) && req.url.contains(":3911/") {
                    ok(LIVE_WSD)
                } else if req.url.ends_with("/eSCL/ScannerCapabilities") {
                    ok("<html>not caps</html>")
                } else {
                    refused(&req)
                }
            },
        };
        let p = probe_host_ports(&t, "h", 8289, 80).unwrap();
        assert!(!p.escl_caps, "non-caps 200 body is not capabilities");
        assert_eq!(p.preferred, Some(JobProtocol::Wsd { port: 3911 }));

        // Only eSCL capabilities answer: still try WSD on its default port.
        let t = FnTransport {
            f: |req: HttpRequest| {
                if req.url.ends_with("/eSCL/ScannerCapabilities") && req.url.contains(":80/") {
                    ok(LIVE_CAPS)
                } else if req.url.ends_with("/eSCL/ScannerCapabilities") {
                    Ok(HttpResponse {
                        status: 404,
                        headers: vec![],
                        body: vec![],
                    })
                } else {
                    refused(&req)
                }
            },
        };
        let p = probe_host_ports(&t, "h", 8289, 9999).unwrap();
        assert!(p.escl_caps && !p.escl_jobs);
        assert_eq!(p.preferred, Some(JobProtocol::Wsd { port: DEFAULT_WSD_PORT }));
    }

    #[test]
    fn split_host_port_accepts_urls_and_bare_hosts() {
        assert_eq!(split_host_port("10.0.0.5", 8289), ("10.0.0.5".into(), 8289));
        assert_eq!(split_host_port("10.0.0.5:9100", 8289), ("10.0.0.5".into(), 9100));
        assert_eq!(
            split_host_port("http://printer.local:3911/scanner", 1),
            ("printer.local".into(), 3911)
        );
        assert_eq!(split_host_port("https://printer.local/", 1), ("printer.local".into(), 1));
        assert_eq!(split_host_port("host:notaport", 7), ("host:notaport".into(), 7));
        assert_eq!(split_host_port("  host  ", 7), ("host".into(), 7));
    }

    #[test]
    fn soap_only_fake_does_not_take_juntest_model_number() {
        use crate::fake::FakeOptions;
        let fake = FakeDevice::start_with(FakeOptions {
            escl_caps: false,
            ..FakeOptions::default()
        })
        .unwrap();
        let t = UreqTransport::default();
        let p = probe_host_ports(&t, &fake.host(), fake.port(), fake.port()).unwrap();
        assert!(
            !p.name.to_ascii_lowercase().contains("juntest"),
            "SOAP ModelNumber junk must not win: {}",
            p.name
        );
        assert_eq!(p.name, crate::model::PRODUCT_NAME);
        assert!(!p.escl_caps);
        match p.preferred {
            Some(JobProtocol::Soap { port }) => assert_eq!(port, fake.port()),
            other => panic!("SOAP-only fake must prefer SOAP, got {other:?}"),
        }
    }
}
