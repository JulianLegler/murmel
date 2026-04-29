use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

const MAX_ENTRIES: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    /// Unix epoch seconds — UTC.
    pub timestamp: u64,
    pub raw: String,
    pub final_text: String,
    pub preset_name: Option<String>,
    #[serde(default)]
    pub audio_seconds: f32,
    #[serde(default)]
    pub stt_cost_usd: f32,
    #[serde(default)]
    pub stt_model: Option<String>,
    #[serde(default)]
    pub refine_model: Option<String>,
    #[serde(default)]
    pub refine_input_tokens: Option<u32>,
    #[serde(default)]
    pub refine_output_tokens: Option<u32>,
    #[serde(default)]
    pub refine_cost_usd: Option<f32>,
    #[serde(default)]
    pub bytes_sent: u64,
    #[serde(default)]
    pub bytes_received: u64,
    #[serde(default)]
    pub context_used: bool,
    #[serde(default)]
    pub context_chars: u32,
}

#[derive(Debug, Default, Clone)]
pub struct CostInfo {
    pub audio_seconds: f32,
    pub stt_cost_usd: f32,
    pub stt_model: Option<String>,
    pub refine_model: Option<String>,
    pub refine_input_tokens: Option<u32>,
    pub refine_output_tokens: Option<u32>,
    pub refine_cost_usd: Option<f32>,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub context_used: bool,
    pub context_chars: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct HistoryFile {
    entries: Vec<HistoryEntry>,
}

pub struct HistoryStore {
    path: PathBuf,
    inner: Mutex<HistoryFile>,
}

impl HistoryStore {
    pub fn open() -> anyhow::Result<Self> {
        let path = Self::file_path()?;
        let inner = if path.exists() {
            let raw = std::fs::read_to_string(&path)?;
            serde_json::from_str(&raw).unwrap_or_default()
        } else {
            HistoryFile::default()
        };
        Ok(Self {
            path,
            inner: Mutex::new(inner),
        })
    }

    pub fn append(
        &self,
        raw: String,
        final_text: String,
        preset_name: Option<String>,
        cost: CostInfo,
    ) {
        let entry = HistoryEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_secs(),
            raw,
            final_text,
            preset_name,
            audio_seconds: cost.audio_seconds,
            stt_cost_usd: cost.stt_cost_usd,
            stt_model: cost.stt_model,
            refine_model: cost.refine_model,
            refine_input_tokens: cost.refine_input_tokens,
            refine_output_tokens: cost.refine_output_tokens,
            refine_cost_usd: cost.refine_cost_usd,
            bytes_sent: cost.bytes_sent,
            bytes_received: cost.bytes_received,
            context_used: cost.context_used,
            context_chars: cost.context_chars,
        };
        let mut inner = self.inner.lock().unwrap();
        inner.entries.push(entry);
        let len = inner.entries.len();
        if len > MAX_ENTRIES {
            inner.entries.drain(0..(len - MAX_ENTRIES));
        }
        if let Err(e) = self.persist(&inner) {
            tracing::warn!(error = %e, "history persist failed");
        }
    }

    pub fn snapshot(&self) -> Vec<HistoryEntry> {
        let inner = self.inner.lock().unwrap();
        let mut v = inner.entries.clone();
        v.reverse(); // newest first
        v
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.entries.clear();
        if let Err(e) = self.persist(&inner) {
            tracing::warn!(error = %e, "history clear persist failed");
        }
    }

    pub fn delete(&self, id: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.entries.retain(|e| e.id != id);
        if let Err(e) = self.persist(&inner) {
            tracing::warn!(error = %e, "history delete persist failed");
        }
    }

    fn persist(&self, inner: &HistoryFile) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(inner)?;
        std::fs::write(&self.path, json)?;
        Ok(())
    }

    fn file_path() -> anyhow::Result<PathBuf> {
        let base = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no APPDATA"))?;
        Ok(base.join("whisper").join("history.json"))
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

#[allow(dead_code)]
pub fn data_dir_for_test() -> Option<&'static Path> {
    None
}
