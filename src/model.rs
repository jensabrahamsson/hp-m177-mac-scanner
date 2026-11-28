use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Model this product is written against.
pub const PRODUCT_NAME: &str = "HP Color LaserJet Pro MFP M177fw";
pub const PRODUCT_SHORT: &str = "M177fw";
/// Finder / Spotlight / window title for the native scan app (validated model).
pub const APP_DISPLAY_NAME: &str = "HP Color LaserJet Pro MFP M177fw Scanner";

/// Bonjour `_uscan._tcp` instance Image Capture lists. M177fw keeps the
/// historical `APP_DISPLAY_NAME`; any other probed make/model gets " Scanner".
pub fn airscan_instance_name(device_name: &str) -> String {
    let n = device_name.trim();
    if n.is_empty() {
        return APP_DISPLAY_NAME.to_string();
    }
    if n.eq_ignore_ascii_case(APP_DISPLAY_NAME) {
        return n.to_string();
    }
    let lower = n.to_ascii_lowercase();
    if lower.ends_with(" scanner") {
        n.to_string()
    } else {
        format!("{n} Scanner")
    }
}
pub const DEFAULT_SOAP_PORT: u16 = 8289;
pub const DEFAULT_ESCL_PORT: u16 = 80;
pub const DEFAULT_WSD_PORT: u16 = 3911;
pub const DEFAULT_IPP_PORT: u16 = 631;
pub const DEFAULT_BRIDGE_PORT: u16 = 8087;

/// Where the original is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanSource {
    Platen,
    Adf,
}

impl ScanSource {
    pub fn parse(raw: &str) -> crate::error::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "platen" | "flatbed" | "glass" => Ok(Self::Platen),
            "adf" | "feeder" => Ok(Self::Adf),
            other => Err(crate::error::Error::InvalidRequest(format!(
                "unknown source '{other}' (use platen or adf)"
            ))),
        }
    }

    /// Value used in the HP SOAP `InputSource` element.
    pub fn soap_name(self) -> &'static str {
        match self {
            Self::Platen => "Platen",
            Self::Adf => "ADF",
        }
    }

    /// Value used in eSCL / PWG `InputSource`.
    pub fn escl_name(self) -> &'static str {
        match self {
            Self::Platen => "Platen",
            Self::Adf => "Feeder",
        }
    }
}

impl fmt::Display for ScanSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Platen => "platen",
            Self::Adf => "adf",
        })
    }
}

/// Color processing requested of the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    Color,
    Gray,
    Lineart,
}

impl ColorMode {
    pub fn parse(raw: &str) -> crate::error::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "color" | "rgb" | "rgb24" | "colour" => Ok(Self::Color),
            "gray" | "grey" | "grayscale" | "greyscale" | "grayscale8" => Ok(Self::Gray),
            "lineart" | "bw" | "b/w" | "black" | "binary" | "blackandwhite1"
            | "blackandwhite" => Ok(Self::Lineart),
            other => Err(crate::error::Error::InvalidRequest(format!(
                "unknown color mode '{other}' (use color, gray, or lineart)"
            ))),
        }
    }

    /// HP SOAP / WSD `ColorProcessing` value as returned by this firmware.
    pub fn soap_name(self) -> &'static str {
        match self {
            Self::Color => "RGB24",
            Self::Gray => "GrayScale8",
            Self::Lineart => "BlackandWhite1",
        }
    }

    /// eSCL `ColorMode` value.
    pub fn escl_name(self) -> &'static str {
        match self {
            Self::Color => "RGB24",
            Self::Gray => "Grayscale8",
            Self::Lineart => "BlackAndWhite1",
        }
    }
}

impl fmt::Display for ColorMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Color => "color",
            Self::Gray => "gray",
            Self::Lineart => "lineart",
        })
    }
}

/// File the user asked to receive. Device jobs return JPEG or BMP/`dib`;
/// PDF and TIFF are produced locally from that raster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Jpeg,
    Pdf,
    Tiff,
}

impl OutputFormat {
    pub fn parse(raw: &str) -> crate::error::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" | "jfif" | "image/jpeg" => Ok(Self::Jpeg),
            "pdf" | "application/pdf" => Ok(Self::Pdf),
            "tif" | "tiff" | "image/tiff" => Ok(Self::Tiff),
            other => Err(crate::error::Error::InvalidRequest(format!(
                "unknown format '{other}' (use jpeg, pdf, or tiff)"
            ))),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Pdf => "pdf",
            Self::Tiff => "tiff",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Pdf => "application/pdf",
            Self::Tiff => "image/tiff",
        }
    }
}

impl fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Jpeg => "jpeg",
            Self::Pdf => "pdf",
            Self::Tiff => "tiff",
        })
    }
}

/// Scan window in the firmware's 1/1000 inch units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl ScanRegion {
    pub fn parse(raw: &str) -> crate::error::Result<Self> {
        let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return Err(crate::error::Error::InvalidRequest(
                "region must be x,y,width,height in 1/1000 inch".into(),
            ));
        }
        let nums: Result<Vec<u32>, _> = parts.iter().map(|p| p.parse()).collect();
        let nums = nums.map_err(|_| {
            crate::error::Error::InvalidRequest("region values must be integers".into())
        })?;
        if nums[2] == 0 || nums[3] == 0 {
            return Err(crate::error::Error::InvalidRequest(
                "region width and height must be > 0".into(),
            ));
        }
        Ok(Self {
            x: nums[0],
            y: nums[1],
            width: nums[2],
            height: nums[3],
        })
    }
}

/// Which job API actually produces images on this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum JobProtocol {
    /// HP SOAP/DIME cycle on port 8289 (`http://tempuri.org/wscn.xsd`).
    Soap { port: u16 },
    /// Native eSCL ScanJobs (present on some firmware; this M177fw returns 404).
    Escl { port: u16 },
    /// Microsoft WSD Scan on port 3911 (`/scanner`, document format `dib`).
    Wsd { port: u16 },
}

impl JobProtocol {
    pub fn soap(port: u16) -> Self {
        Self::Soap { port }
    }
}

/// A persisted scanner the user added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub id: String,
    pub name: String,
    pub host: String,
    pub job: JobProtocol,
    pub has_escl_caps: bool,
    pub has_platen: bool,
    pub has_adf: bool,
    pub uuid: Option<String>,
}

impl DeviceRecord {
    pub fn soap_url(&self) -> Option<String> {
        match self.job {
            JobProtocol::Soap { port } => Some(format!("http://{}:{}/", self.host, port)),
            JobProtocol::Escl { .. } | JobProtocol::Wsd { .. } => None,
        }
    }

    pub fn escl_base(&self) -> Option<String> {
        match self.job {
            JobProtocol::Escl { port } => Some(format!("http://{}:{}/eSCL", self.host, port)),
            JobProtocol::Soap { .. } | JobProtocol::Wsd { .. } if self.has_escl_caps => {
                Some(format!("http://{}:{}/eSCL", self.host, DEFAULT_ESCL_PORT))
            }
            _ => None,
        }
    }
}

/// Parameters for one scan job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    pub source: ScanSource,
    pub color: ColorMode,
    pub dpi: u32,
    pub format: OutputFormat,
    pub output: Option<PathBuf>,
    pub region: Option<ScanRegion>,
}

impl Default for ScanRequest {
    fn default() -> Self {
        Self {
            source: ScanSource::Platen,
            color: ColorMode::Color,
            dpi: 300,
            format: OutputFormat::Jpeg,
            output: None,
            region: None,
        }
    }
}

impl ScanRequest {
    pub fn validate(&self) -> crate::error::Result<()> {
        if self.dpi == 0 || self.dpi > 1200 {
            return Err(crate::error::Error::InvalidRequest(format!(
                "resolution {} dpi is out of range (1–1200)",
                self.dpi
            )));
        }
        Ok(())
    }

    /// Firmware media box in 1/1000 inch (Letter / A4-class).
    pub fn media_size(&self) -> (u32, u32) {
        match self.source {
            ScanSource::Platen => (8500, 11690),
            ScanSource::Adf => (8500, 14000),
        }
    }

    pub fn region_or_full(&self) -> ScanRegion {
        let (width, height) = self.media_size();
        self.region.unwrap_or(ScanRegion {
            x: 0,
            y: 0,
            width,
            height,
        })
    }
}

/// macOS Documents folder, or the current directory if HOME is unset.
pub fn default_scan_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Documents"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `~/Documents/scan-<unix-seconds>.<ext>`
pub fn default_scan_path(format: OutputFormat) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    default_scan_dir().join(format!("scan-{ts}.{}", format.extension()))
}

/// Bytes returned by a completed job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOutput {
    pub bytes: Vec<u8>,
    pub format: OutputFormat,
    pub source: ScanSource,
    pub color: ColorMode,
    pub dpi: u32,
}

/// Result of probing a host for scan endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub host: String,
    pub name: String,
    pub soap: Option<SoapCapabilities>,
    pub escl_caps: bool,
    pub escl_jobs: bool,
    pub preferred: Option<JobProtocol>,
}

impl ProbeResult {
    pub fn into_device(self) -> crate::error::Result<DeviceRecord> {
        let job = self.preferred.clone().ok_or_else(|| {
            crate::error::Error::NoScanProtocol {
                host: self.host.clone(),
                soap_port: DEFAULT_SOAP_PORT,
            }
        })?;
        let (has_platen, has_adf) = match &self.soap {
            Some(c) => (c.platen, c.adf),
            None => (true, true),
        };
        Ok(DeviceRecord {
            id: slug_id(&self.host),
            name: self.name,
            host: self.host,
            job,
            has_escl_caps: self.escl_caps,
            has_platen,
            has_adf,
            uuid: None,
        })
    }
}

/// Subset of SOAP `GetScannerElements` we care about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoapCapabilities {
    pub formats: Vec<String>,
    pub colors: Vec<String>,
    pub platen: bool,
    pub adf: bool,
    pub adf_duplex: bool,
    pub state: String,
    pub paper_in_adf: bool,
    pub platen_max: (u32, u32),
    pub adf_max: (u32, u32),
    pub platen_optical_dpi: u32,
    pub adf_optical_dpi: u32,
    pub make_and_model: Option<String>,
}

impl SoapCapabilities {
    pub fn supports_color(&self, mode: ColorMode) -> bool {
        let needle = mode.soap_name().to_ascii_lowercase();
        self.colors
            .iter()
            .any(|c| c.to_ascii_lowercase().replace('-', "") == needle.to_ascii_lowercase())
            || self.colors.iter().any(|c| {
                let n = c.to_ascii_lowercase();
                match mode {
                    ColorMode::Color => n.contains("rgb24"),
                    ColorMode::Gray => n.contains("gray"),
                    ColorMode::Lineart => n.contains("black") || n.contains("bw"),
                }
            })
    }
}

/// A device seen on the LAN (mDNS) before it is probed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub name: String,
    pub host: String,
    pub service: String,
    pub port: u16,
}

pub fn slug_id(host: &str) -> String {
    let cleaned: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "scanner".into()
    } else {
        cleaned
    }
}

/// Outcome of the optional AirPrint add-printer helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrintAddOutcome {
    LeftExisting { queue: String },
    Added { queue: String, uri: String },
    Skipped { reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m177fw_airscan_instance_stays_historical_display_name() {
        assert_eq!(airscan_instance_name(PRODUCT_NAME), APP_DISPLAY_NAME);
        assert_eq!(airscan_instance_name(APP_DISPLAY_NAME), APP_DISPLAY_NAME);
        assert_eq!(
            airscan_instance_name(&format!("  {PRODUCT_NAME}  ")),
            APP_DISPLAY_NAME
        );
        assert_eq!(airscan_instance_name(""), APP_DISPLAY_NAME);
        assert_eq!(
            airscan_instance_name("Other LAN MFP"),
            "Other LAN MFP Scanner"
        );
        assert_eq!(
            airscan_instance_name("Other LAN MFP Scanner"),
            "Other LAN MFP Scanner"
        );
    }

    fn invalid(err: crate::error::Error) -> String {
        match err {
            crate::error::Error::InvalidRequest(m) => m,
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }

    #[test]
    fn scan_source_accepts_aliases_and_names_each_protocol() {
        for raw in ["platen", " Flatbed ", "GLASS"] {
            assert_eq!(ScanSource::parse(raw).unwrap(), ScanSource::Platen, "{raw}");
        }
        for raw in ["adf", "Feeder"] {
            assert_eq!(ScanSource::parse(raw).unwrap(), ScanSource::Adf, "{raw}");
        }
        let msg = invalid(ScanSource::parse("Tray2").unwrap_err());
        assert!(msg.contains("'tray2'") && msg.contains("platen or adf"), "{msg}");
        assert_eq!(ScanSource::Platen.soap_name(), "Platen");
        assert_eq!(ScanSource::Adf.soap_name(), "ADF");
        assert_eq!(ScanSource::Platen.escl_name(), "Platen");
        assert_eq!(ScanSource::Adf.escl_name(), "Feeder");
        assert_eq!(ScanSource::Platen.to_string(), "platen");
        assert_eq!(ScanSource::Adf.to_string(), "adf");
    }

    #[test]
    fn color_mode_accepts_aliases_and_names_each_protocol() {
        for raw in ["color", "RGB", "rgb24", "colour"] {
            assert_eq!(ColorMode::parse(raw).unwrap(), ColorMode::Color, "{raw}");
        }
        for raw in ["gray", "grey", "Grayscale", "greyscale", "grayscale8"] {
            assert_eq!(ColorMode::parse(raw).unwrap(), ColorMode::Gray, "{raw}");
        }
        for raw in ["lineart", "bw", "b/w", "black", "binary", "BlackAndWhite1", "blackandwhite"] {
            assert_eq!(ColorMode::parse(raw).unwrap(), ColorMode::Lineart, "{raw}");
        }
        let msg = invalid(ColorMode::parse("sepia").unwrap_err());
        assert!(msg.contains("'sepia'") && msg.contains("color, gray, or lineart"), "{msg}");
        let modes = [ColorMode::Color, ColorMode::Gray, ColorMode::Lineart];
        let shown: Vec<_> = modes.iter().map(|m| m.to_string()).collect();
        assert_eq!(shown, ["color", "gray", "lineart"]);
        // Display round-trips through parse.
        for m in modes {
            assert_eq!(ColorMode::parse(&m.to_string()).unwrap(), m);
        }
    }

    #[test]
    fn output_format_accepts_aliases_with_extension_and_mime() {
        for raw in ["jpg", "JPEG", "jfif", "image/jpeg"] {
            assert_eq!(OutputFormat::parse(raw).unwrap(), OutputFormat::Jpeg, "{raw}");
        }
        for raw in ["pdf", "application/pdf"] {
            assert_eq!(OutputFormat::parse(raw).unwrap(), OutputFormat::Pdf, "{raw}");
        }
        for raw in ["tif", "TIFF", "image/tiff"] {
            assert_eq!(OutputFormat::parse(raw).unwrap(), OutputFormat::Tiff, "{raw}");
        }
        let msg = invalid(OutputFormat::parse("png").unwrap_err());
        assert!(msg.contains("'png'") && msg.contains("jpeg, pdf, or tiff"), "{msg}");
        let all = [OutputFormat::Jpeg, OutputFormat::Pdf, OutputFormat::Tiff];
        let ext: Vec<_> = all.iter().map(|f| f.extension()).collect();
        let mime: Vec<_> = all.iter().map(|f| f.mime()).collect();
        assert_eq!(ext, ["jpg", "pdf", "tiff"]);
        assert_eq!(mime, ["image/jpeg", "application/pdf", "image/tiff"]);
        for f in all {
            assert_eq!(OutputFormat::parse(&f.to_string()).unwrap(), f);
            assert_eq!(OutputFormat::parse(f.extension()).unwrap(), f);
            assert_eq!(OutputFormat::parse(f.mime()).unwrap(), f);
        }
    }

    #[test]
    fn scan_region_parses_and_rejects_bad_input() {
        assert_eq!(
            ScanRegion::parse(" 10, 20 ,300,400").unwrap(),
            ScanRegion {
                x: 10,
                y: 20,
                width: 300,
                height: 400
            }
        );
        let msg = invalid(ScanRegion::parse("1,2,3").unwrap_err());
        assert!(msg.contains("x,y,width,height"), "{msg}");
        let msg = invalid(ScanRegion::parse("1,2,3,4,5").unwrap_err());
        assert!(msg.contains("x,y,width,height"), "{msg}");
        let msg = invalid(ScanRegion::parse("1,2,three,4").unwrap_err());
        assert!(msg.contains("integers"), "{msg}");
        let msg = invalid(ScanRegion::parse("1,2,-3,4").unwrap_err());
        assert!(msg.contains("integers"), "{msg}");
        let msg = invalid(ScanRegion::parse("0,0,0,100").unwrap_err());
        assert!(msg.contains("> 0"), "{msg}");
        let msg = invalid(ScanRegion::parse("0,0,100,0").unwrap_err());
        assert!(msg.contains("> 0"), "{msg}");
    }

    fn record(job: JobProtocol, has_escl_caps: bool) -> DeviceRecord {
        DeviceRecord {
            id: "id".into(),
            name: PRODUCT_NAME.into(),
            host: "10.0.0.9".into(),
            job,
            has_escl_caps,
            has_platen: true,
            has_adf: true,
            uuid: None,
        }
    }

    #[test]
    fn device_urls_follow_the_saved_job_protocol() {
        let soap = record(JobProtocol::soap(8289), true);
        assert_eq!(soap.soap_url().as_deref(), Some("http://10.0.0.9:8289/"));
        assert_eq!(soap.escl_base().as_deref(), Some("http://10.0.0.9:80/eSCL"));
        let soap_no_caps = record(JobProtocol::Soap { port: 8289 }, false);
        assert_eq!(soap_no_caps.escl_base(), None);

        let escl = record(JobProtocol::Escl { port: 8080 }, false);
        assert_eq!(escl.soap_url(), None);
        assert_eq!(escl.escl_base().as_deref(), Some("http://10.0.0.9:8080/eSCL"));

        let wsd = record(JobProtocol::Wsd { port: 3911 }, true);
        assert_eq!(wsd.soap_url(), None);
        assert_eq!(wsd.escl_base().as_deref(), Some("http://10.0.0.9:80/eSCL"));
        assert_eq!(record(JobProtocol::Wsd { port: 3911 }, false).escl_base(), None);
    }

    #[test]
    fn device_record_json_keeps_job_kind_tag() {
        let rec = record(JobProtocol::Wsd { port: 3911 }, true);
        let json = serde_json::to_string(&rec).unwrap();
        assert!(json.contains(r#""job":{"kind":"wsd","port":3911}"#), "{json}");
        let back: DeviceRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, rec);
    }

    #[test]
    fn scan_request_validates_dpi_and_fills_media_box() {
        let mut req = ScanRequest::default();
        assert_eq!(req.source, ScanSource::Platen);
        assert_eq!(req.color, ColorMode::Color);
        assert_eq!(req.dpi, 300);
        assert_eq!(req.format, OutputFormat::Jpeg);
        req.validate().unwrap();
        for dpi in [1, 1200] {
            req.dpi = dpi;
            req.validate().unwrap();
        }
        for dpi in [0, 1201] {
            req.dpi = dpi;
            let msg = invalid(req.validate().unwrap_err());
            assert!(msg.contains(&format!("{dpi} dpi")) && msg.contains("1–1200"), "{msg}");
        }
        assert_eq!(req.media_size(), (8500, 11690));
        assert_eq!(
            req.region_or_full(),
            ScanRegion {
                x: 0,
                y: 0,
                width: 8500,
                height: 11690
            }
        );
        req.source = ScanSource::Adf;
        assert_eq!(req.media_size(), (8500, 14000));
        assert_eq!(req.region_or_full().height, 14000);
        let crop = ScanRegion {
            x: 1,
            y: 2,
            width: 3,
            height: 4,
        };
        req.region = Some(crop);
        assert_eq!(req.region_or_full(), crop);
    }

    #[test]
    fn default_scan_path_lands_in_documents_with_extension() {
        let p = default_scan_path(OutputFormat::Pdf);
        assert_eq!(p.parent().unwrap(), default_scan_dir());
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("scan-") && name.ends_with(".pdf"), "{name}");
        let stamp = &name["scan-".len()..name.len() - ".pdf".len()];
        assert!(stamp.parse::<u64>().unwrap() > 0, "{name}");
        if std::env::var_os("HOME").is_some() {
            assert!(default_scan_dir().ends_with("Documents"));
        }
    }

    fn caps(colors: &[&str], platen: bool, adf: bool) -> SoapCapabilities {
        SoapCapabilities {
            formats: vec!["jfif".into()],
            colors: colors.iter().map(|c| c.to_string()).collect(),
            platen,
            adf,
            adf_duplex: false,
            state: "Idle".into(),
            paper_in_adf: false,
            platen_max: (8500, 11690),
            adf_max: (8500, 14000),
            platen_optical_dpi: 1200,
            adf_optical_dpi: 300,
            make_and_model: None,
        }
    }

    #[test]
    fn soap_capabilities_match_firmware_color_spellings() {
        let full = caps(&["RGB24", "GrayScale8", "BlackandWhite1"], true, true);
        assert!(full.supports_color(ColorMode::Color));
        assert!(full.supports_color(ColorMode::Gray));
        assert!(full.supports_color(ColorMode::Lineart));
        let loose = caps(&["rgb-24", "Gray16", "bw"], true, true);
        assert!(loose.supports_color(ColorMode::Color));
        assert!(loose.supports_color(ColorMode::Gray));
        assert!(loose.supports_color(ColorMode::Lineart));
        let color_only = caps(&["RGB24"], true, true);
        assert!(!color_only.supports_color(ColorMode::Gray));
        assert!(!color_only.supports_color(ColorMode::Lineart));
        let none = caps(&[], true, true);
        assert!(!none.supports_color(ColorMode::Color));
    }

    #[test]
    fn probe_result_becomes_device_or_explains_missing_protocol() {
        let probe = ProbeResult {
            host: "Scanner_1.local".into(),
            name: "Some MFP".into(),
            soap: Some(caps(&["RGB24"], true, false)),
            escl_caps: true,
            escl_jobs: false,
            preferred: Some(JobProtocol::Soap { port: 8289 }),
        };
        let dev = probe.clone().into_device().unwrap();
        assert_eq!(dev.id, "scanner-1.local");
        assert_eq!(dev.name, "Some MFP");
        assert_eq!(dev.host, "Scanner_1.local");
        assert_eq!(dev.job, JobProtocol::Soap { port: 8289 });
        assert!(dev.has_escl_caps);
        assert!(dev.has_platen && !dev.has_adf, "SOAP caps decide platen/ADF");
        assert_eq!(dev.uuid, None);

        let wsd_only = ProbeResult {
            soap: None,
            preferred: Some(JobProtocol::Wsd { port: 3911 }),
            ..probe.clone()
        };
        let dev = wsd_only.into_device().unwrap();
        assert!(dev.has_platen && dev.has_adf, "without SOAP caps assume both");

        let nothing = ProbeResult {
            preferred: None,
            ..probe
        };
        match nothing.into_device().unwrap_err() {
            crate::error::Error::NoScanProtocol { host, soap_port } => {
                assert_eq!(host, "Scanner_1.local");
                assert_eq!(soap_port, DEFAULT_SOAP_PORT);
            }
            other => panic!("expected NoScanProtocol, got {other:?}"),
        }
    }

    #[test]
    fn slug_id_is_lowercase_and_filesystem_safe() {
        assert_eq!(slug_id("192.168.0.20"), "192.168.0.20");
        assert_eq!(slug_id("My Printer.LOCAL"), "my-printer.local");
        assert_eq!(slug_id("host:8289/x"), "host-8289-x");
        assert_eq!(slug_id(""), "scanner");
    }
}
