use crate::error::{Error, Result};
use crate::model::DeviceRecord;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const ENV_HOME: &str = "HP_M177_HOME";
const FILENAME: &str = "devices.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceStoreFile {
    pub devices: Vec<DeviceRecord>,
    #[serde(default)]
    pub default_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Store {
    pub path: PathBuf,
    data: DeviceStoreFile,
}

impl Store {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        let path = dir.join(FILENAME);
        let data = if path.exists() {
            let raw = fs::read_to_string(&path)?;
            serde_json::from_str(&raw)?
        } else {
            DeviceStoreFile::default()
        };
        Ok(Self { path, data })
    }

    pub fn from_env_or_default() -> Result<Self> {
        Self::open(config_dir())
    }

    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = serde_json::to_string_pretty(&self.data)?;
        fs::write(&self.path, raw)?;
        Ok(())
    }

    pub fn upsert(&mut self, device: DeviceRecord) -> Result<DeviceRecord> {
        if let Some(existing) = self
            .data
            .devices
            .iter_mut()
            .find(|d| d.id == device.id || d.host == device.host)
        {
            *existing = device.clone();
        } else {
            self.data.devices.push(device.clone());
        }
        self.data.default_id = Some(device.id.clone());
        self.save()?;
        Ok(device)
    }

    pub fn list(&self) -> &[DeviceRecord] {
        &self.data.devices
    }

    pub fn get(&self, id_or_host: &str) -> Result<DeviceRecord> {
        self.data
            .devices
            .iter()
            .find(|d| d.id == id_or_host || d.host == id_or_host || d.name == id_or_host)
            .cloned()
            .ok_or_else(|| Error::UnknownDevice(id_or_host.to_string()))
    }

    pub fn default_device(&self) -> Result<DeviceRecord> {
        if let Some(id) = &self.data.default_id {
            if let Ok(d) = self.get(id) {
                return Ok(d);
            }
        }
        self.data
            .devices
            .first()
            .cloned()
            .ok_or_else(|| Error::msg("no scanners added yet; run `hp-m177 add <host>`"))
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(p) = std::env::var(ENV_HOME) {
        return PathBuf::from(p);
    }
    if let Some(base) = std::env::var_os("HOME") {
        return PathBuf::from(base)
            .join("Library")
            .join("Application Support")
            .join("hp-m177");
    }
    PathBuf::from(".").join(".hp-m177")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::JobProtocol;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("hp-m177-store-{label}-{n}"))
    }

    fn rec(id: &str, host: &str, name: &str) -> DeviceRecord {
        DeviceRecord {
            id: id.into(),
            name: name.into(),
            host: host.into(),
            job: JobProtocol::Wsd { port: 3911 },
            has_escl_caps: true,
            has_platen: true,
            has_adf: true,
            uuid: None,
        }
    }

    #[test]
    fn empty_store_explains_how_to_add_and_rejects_unknown() {
        let dir = temp_dir("empty").join("nested");
        let store = Store::open(&dir).unwrap();
        assert!(dir.is_dir(), "open creates the config directory");
        assert!(store.list().is_empty());
        let err = store.default_device().unwrap_err().to_string();
        assert!(
            err.contains("no scanners added yet") && err.contains("hp-m177 add"),
            "{err}"
        );
        match store.get("nope").unwrap_err() {
            Error::UnknownDevice(id) => assert_eq!(id, "nope"),
            other => panic!("expected UnknownDevice, got {other:?}"),
        }
        let msg = store.get("nope").unwrap_err().to_string();
        assert!(msg.contains("'nope'") && msg.contains("hp-m177 add"), "{msg}");
        assert!(!store.path.exists(), "a read-only open writes nothing");
    }

    #[test]
    fn upsert_persists_replaces_by_id_or_host_and_sets_default() {
        let dir = temp_dir("upsert");
        let mut store = Store::open(&dir).unwrap();
        store.upsert(rec("a", "10.0.0.1", "First")).unwrap();
        store.upsert(rec("b", "10.0.0.2", "Second")).unwrap();
        assert_eq!(store.default_device().unwrap().id, "b");

        // Same host, new id: replaces the entry instead of duplicating it.
        store.upsert(rec("a2", "10.0.0.1", "First again")).unwrap();
        assert_eq!(store.list().len(), 2);
        assert_eq!(store.default_device().unwrap().name, "First again");
        // Same id, new host: also replaces.
        store.upsert(rec("b", "10.0.0.3", "Second moved")).unwrap();
        assert_eq!(store.list().len(), 2);

        // get() matches id, host, or name.
        assert_eq!(store.get("a2").unwrap().host, "10.0.0.1");
        assert_eq!(store.get("10.0.0.3").unwrap().id, "b");
        assert_eq!(store.get("Second moved").unwrap().id, "b");

        let reopened = Store::open(&dir).unwrap();
        assert_eq!(reopened.list(), store.list());
        assert_eq!(reopened.default_device().unwrap().id, "b");
    }

    #[test]
    fn stale_default_id_falls_back_to_first_device() {
        let dir = temp_dir("stale");
        std::fs::create_dir_all(&dir).unwrap();
        let file = DeviceStoreFile {
            devices: vec![rec("x", "10.0.0.7", "Only")],
            default_id: Some("gone".into()),
        };
        std::fs::write(dir.join(FILENAME), serde_json::to_string(&file).unwrap()).unwrap();
        let store = Store::open(&dir).unwrap();
        assert_eq!(store.default_device().unwrap().id, "x");

        // Older files without default_id still load.
        std::fs::write(
            dir.join(FILENAME),
            r#"{"devices":[{"id":"y","name":"N","host":"h","job":{"kind":"soap","port":8289},
                "has_escl_caps":false,"has_platen":true,"has_adf":false,"uuid":null}]}"#,
        )
        .unwrap();
        let store = Store::open(&dir).unwrap();
        assert_eq!(
            store.default_device().unwrap().job,
            JobProtocol::Soap { port: 8289 }
        );
    }

    #[test]
    fn corrupt_store_file_is_an_error_not_a_reset() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILENAME), "{ not json").unwrap();
        let err = Store::open(&dir).unwrap_err();
        assert!(matches!(err, Error::Json(_)), "{err:?}");
        assert_eq!(
            std::fs::read_to_string(dir.join(FILENAME)).unwrap(),
            "{ not json",
            "the user's file is left untouched"
        );
    }

    #[test]
    fn save_recreates_a_removed_directory() {
        let dir = temp_dir("resave");
        let mut store = Store::open(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        store.upsert(rec("z", "10.0.0.9", "Z")).unwrap();
        assert!(dir.join(FILENAME).is_file());
    }
}
