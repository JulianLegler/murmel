use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Dictation,
    Tts,
}

/// Per-stage latencies for a single dictation, in milliseconds. Every field
/// is optional because the pipeline only fills in stages that actually ran
/// (e.g. `refine_ms` is `None` when the active preset has `skip_refine`,
/// `time_to_first_delta_ms` is `None` outside Live mode).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Timings {
    /// Wall-clock from recording start (first hotkey press) to stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_ms: Option<u64>,
    /// Downsample to 16 kHz mono + silence-aware splitting (no encoding).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preprocess_ms: Option<u64>,
    /// Sum of per-chunk encode + multipart upload + Whisper response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stt_ms: Option<u64>,
    /// LLM round-trip (Clipboard mode) or full stream duration (Streaming).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refine_ms: Option<u64>,
    /// Streaming only: refine start → first text delta arrival.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_to_first_delta_ms: Option<u64>,
    /// Clipboard set + Ctrl+V + restore. Streaming/Live: total typing time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste_ms: Option<u64>,
    /// End-to-end from "user released hotkey" to "paste / stream done".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_ms: Option<u64>,
    /// Live session: WebSocket open + session.update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws_connect_ms: Option<u64>,
    /// Live mode: stop_recording → close (commit + flush window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalize_ms: Option<u64>,
    /// Set when a live session was attempted but the batch path produced the
    /// text; holds the reason (connect failure, server error, timeout, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_fallback_reason: Option<String>,
}

impl Default for HistoryKind {
    fn default() -> Self { HistoryKind::Dictation }
}

#[derive(Debug, Clone)]
pub struct TtsMeta {
    /// The synthesised text. Stored in the `final_text` column for
    /// uniformity with dictation entries (so the History UI shows it
    /// without column branching).
    pub text: String,
    pub chars: u32,
    pub voice: String,
    pub model: String,
    pub cost_usd: f32,
    pub bytes_received: u64,
}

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
    #[serde(default)]
    pub kind: HistoryKind,
    #[serde(default)]
    pub tts_chars: Option<u32>,
    #[serde(default)]
    pub tts_voice: Option<String>,
    #[serde(default)]
    pub tts_model: Option<String>,
    #[serde(default)]
    pub tts_cost_usd: Option<f32>,
    #[serde(default)]
    pub app_rule_name: Option<String>,
    #[serde(default)]
    pub timings: Timings,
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
    pub app_rule_name: Option<String>,
    pub timings: Timings,
}

/// SQLite-backed dictation history. Replaces an earlier rolling-200-entry
/// JSON file; legacy `history.json` is auto-migrated on first open.
pub struct HistoryStore {
    conn: Mutex<Connection>,
}

impl HistoryStore {
    pub fn open() -> anyhow::Result<Self> {
        let dir = data_dir()?;
        std::fs::create_dir_all(&dir)?;
        let db_path = dir.join("history.db");
        let json_path = dir.join("history.json");
        Self::open_at(&db_path, Some(&json_path))
    }

    /// Open (and create + migrate) a history store at an explicit path. The
    /// `legacy_json` argument lets callers point at an old file to import; if
    /// it's `None` the import step is skipped. Used by tests.
    pub fn open_at(db_path: &Path, legacy_json: Option<&Path>) -> anyhow::Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        // WAL mode lets readers run concurrently with the single writer and
        // gives durable writes without an O(file) fsync per transaction.
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        Self::apply_schema(&conn)?;

        // One-shot migration: if the legacy JSON still exists and the DB is
        // empty, pull every entry into the DB inside a transaction, then
        // rename the JSON to `.migrated` so we never re-import on the next
        // boot. Renaming (not deleting) keeps an obvious recovery copy.
        if let Some(json_path) = legacy_json {
            if json_path.exists() && row_count(&conn)? == 0 {
                if let Err(e) = migrate_from_json(&conn, json_path) {
                    tracing::warn!(error = %e, "history JSON migration failed; leaving file in place");
                }
            }
        }

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn append(
        &self,
        raw: String,
        final_text: String,
        preset_name: Option<String>,
        cost: CostInfo,
    ) -> String {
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
            kind: HistoryKind::Dictation,
            tts_chars: None,
            tts_voice: None,
            tts_model: None,
            tts_cost_usd: None,
            app_rule_name: cost.app_rule_name,
            timings: cost.timings,
        };
        let conn = self.conn.lock().unwrap();
        if let Err(e) = insert_one(&conn, &entry) {
            tracing::warn!(error = %e, "history insert failed");
        }
        entry.id
    }

    pub fn append_tts(&self, meta: TtsMeta) {
        let entry = HistoryEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_secs(),
            raw: meta.text.clone(),
            final_text: meta.text,
            preset_name: None,
            audio_seconds: 0.0,
            stt_cost_usd: 0.0,
            stt_model: None,
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
            bytes_sent: 0,
            bytes_received: meta.bytes_received,
            context_used: false,
            context_chars: 0,
            kind: HistoryKind::Tts,
            tts_chars: Some(meta.chars),
            tts_voice: Some(meta.voice),
            tts_model: Some(meta.model),
            tts_cost_usd: Some(meta.cost_usd),
            app_rule_name: None,
            timings: Timings::default(),
        };
        let conn = self.conn.lock().unwrap();
        if let Err(e) = insert_one(&conn, &entry) {
            tracing::warn!(error = %e, "history (tts) insert failed");
        }
    }

    pub fn snapshot(&self) -> Vec<HistoryEntry> {
        let conn = self.conn.lock().unwrap();
        match select_all(&conn) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "history snapshot failed");
                Vec::new()
            }
        }
    }

    pub fn clear(&self) {
        let conn = self.conn.lock().unwrap();
        if let Err(e) = conn.execute("DELETE FROM history", []) {
            tracing::warn!(error = %e, "history clear failed");
        }
    }

    pub fn delete(&self, id: &str) {
        let conn = self.conn.lock().unwrap();
        if let Err(e) = conn.execute("DELETE FROM history WHERE id = ?1", params![id]) {
            tracing::warn!(error = %e, "history delete failed");
        }
    }

    fn apply_schema(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS history (
                id                   TEXT PRIMARY KEY,
                timestamp            INTEGER NOT NULL,
                raw                  TEXT NOT NULL,
                final_text           TEXT NOT NULL,
                preset_name          TEXT,
                audio_seconds        REAL NOT NULL DEFAULT 0,
                stt_cost_usd         REAL NOT NULL DEFAULT 0,
                stt_model            TEXT,
                refine_model         TEXT,
                refine_input_tokens  INTEGER,
                refine_output_tokens INTEGER,
                refine_cost_usd      REAL,
                bytes_sent           INTEGER NOT NULL DEFAULT 0,
                bytes_received       INTEGER NOT NULL DEFAULT 0,
                context_used         INTEGER NOT NULL DEFAULT 0,
                context_chars        INTEGER NOT NULL DEFAULT 0,
                kind                 TEXT NOT NULL DEFAULT 'dictation',
                tts_chars            INTEGER,
                tts_voice            TEXT,
                tts_model            TEXT,
                tts_cost_usd         REAL,
                app_rule_name        TEXT,
                timings_json         TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_history_timestamp
                ON history(timestamp DESC);
            "#,
        )?;
        // ALTER TABLE for upgrades from a pre-TTS schema. SQLite has no
        // IF NOT EXISTS for columns, so we attempt each ADD COLUMN and
        // swallow the "duplicate column" error.
        for stmt in [
            "ALTER TABLE history ADD COLUMN kind TEXT NOT NULL DEFAULT 'dictation'",
            "ALTER TABLE history ADD COLUMN tts_chars INTEGER",
            "ALTER TABLE history ADD COLUMN tts_voice TEXT",
            "ALTER TABLE history ADD COLUMN tts_model TEXT",
            "ALTER TABLE history ADD COLUMN tts_cost_usd REAL",
            "ALTER TABLE history ADD COLUMN app_rule_name TEXT",
            "ALTER TABLE history ADD COLUMN timings_json TEXT",
        ] {
            match conn.execute(stmt, []) {
                Ok(_) => {}
                Err(rusqlite::Error::SqliteFailure(_, Some(msg)))
                    if msg.contains("duplicate column name") => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

fn data_dir() -> anyhow::Result<PathBuf> {
    let base = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no APPDATA"))?;
    Ok(base.join("murmel"))
}

fn row_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))
}

fn insert_one(conn: &Connection, e: &HistoryEntry) -> rusqlite::Result<()> {
    let timings_json = serde_json::to_string(&e.timings).ok();
    conn.execute(
        r#"INSERT OR REPLACE INTO history (
            id, timestamp, raw, final_text, preset_name,
            audio_seconds, stt_cost_usd, stt_model,
            refine_model, refine_input_tokens, refine_output_tokens, refine_cost_usd,
            bytes_sent, bytes_received, context_used, context_chars,
            kind, tts_chars, tts_voice, tts_model, tts_cost_usd, app_rule_name, timings_json
        ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"#,
        params![
            e.id,
            e.timestamp as i64,
            e.raw,
            e.final_text,
            e.preset_name,
            e.audio_seconds as f64,
            e.stt_cost_usd as f64,
            e.stt_model,
            e.refine_model,
            e.refine_input_tokens,
            e.refine_output_tokens,
            e.refine_cost_usd.map(|v| v as f64),
            e.bytes_sent as i64,
            e.bytes_received as i64,
            e.context_used as i32,
            e.context_chars as i64,
            match e.kind { HistoryKind::Dictation => "dictation", HistoryKind::Tts => "tts" },
            e.tts_chars,
            e.tts_voice,
            e.tts_model,
            e.tts_cost_usd.map(|v| v as f64),
            e.app_rule_name,
            timings_json,
        ],
    )?;
    Ok(())
}

fn select_all(conn: &Connection) -> rusqlite::Result<Vec<HistoryEntry>> {
    let mut stmt = conn.prepare(
        r#"SELECT
            id, timestamp, raw, final_text, preset_name,
            audio_seconds, stt_cost_usd, stt_model,
            refine_model, refine_input_tokens, refine_output_tokens, refine_cost_usd,
            bytes_sent, bytes_received, context_used, context_chars,
            kind, tts_chars, tts_voice, tts_model, tts_cost_usd, app_rule_name
          , timings_json
          FROM history
          ORDER BY timestamp DESC, id DESC"#,
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(HistoryEntry {
            id: r.get(0)?,
            timestamp: r.get::<_, i64>(1)? as u64,
            raw: r.get(2)?,
            final_text: r.get(3)?,
            preset_name: r.get(4)?,
            audio_seconds: r.get::<_, f64>(5)? as f32,
            stt_cost_usd: r.get::<_, f64>(6)? as f32,
            stt_model: r.get(7)?,
            refine_model: r.get(8)?,
            refine_input_tokens: r.get::<_, Option<i64>>(9)?.map(|v| v as u32),
            refine_output_tokens: r.get::<_, Option<i64>>(10)?.map(|v| v as u32),
            refine_cost_usd: r.get::<_, Option<f64>>(11)?.map(|v| v as f32),
            bytes_sent: r.get::<_, i64>(12)? as u64,
            bytes_received: r.get::<_, i64>(13)? as u64,
            context_used: r.get::<_, i32>(14)? != 0,
            context_chars: r.get::<_, i64>(15)? as u32,
            kind: match r.get::<_, String>(16)?.as_str() {
                "tts" => HistoryKind::Tts,
                _ => HistoryKind::Dictation,
            },
            tts_chars: r.get::<_, Option<i64>>(17)?.map(|v| v as u32),
            tts_voice: r.get(18)?,
            tts_model: r.get(19)?,
            tts_cost_usd: r.get::<_, Option<f64>>(20)?.map(|v| v as f32),
            app_rule_name: r.get(21)?,
            timings: r
                .get::<_, Option<String>>(22)?
                .and_then(|s| serde_json::from_str::<Timings>(&s).ok())
                .unwrap_or_default(),
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
}

/// Imports `history.json` (the rolling JSON store used before the SQLite
/// migration) and renames it to `history.json.migrated` on success. Older
/// versions of the file might be missing some fields; the `#[serde(default)]`
/// attributes on `HistoryEntry` cover that.
fn migrate_from_json(conn: &Connection, json_path: &Path) -> anyhow::Result<()> {
    #[derive(Deserialize)]
    struct LegacyFile {
        #[serde(default)]
        entries: Vec<HistoryEntry>,
    }
    let raw = std::fs::read_to_string(json_path)?;
    let file: LegacyFile = serde_json::from_str(&raw)?;
    let count = file.entries.len();
    if count == 0 {
        // Empty file — still rename to avoid re-checking on every boot.
        let _ = std::fs::rename(
            json_path,
            json_path.with_extension("json.migrated"),
        );
        return Ok(());
    }

    // Single transaction so 200+ inserts are one fsync.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| anyhow::anyhow!("begin tx: {e}"))?;
    for entry in &file.entries {
        insert_one(&tx, entry)?;
    }
    tx.commit()?;
    tracing::info!(imported = count, "migrated history.json into SQLite");

    // Rename rather than delete — keep the old file as an obvious backup
    // until the user (or a future cleanup pass) removes it.
    if let Err(e) = std::fs::rename(json_path, json_path.with_extension("json.migrated"))
    {
        tracing::warn!(error = %e, "post-migration rename failed");
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn open_temp() -> (TempDir, HistoryStore) {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("history.db");
        let store = HistoryStore::open_at(&db, None).unwrap();
        (dir, store)
    }

    fn cost(audio: f32, stt: f32) -> CostInfo {
        CostInfo {
            audio_seconds: audio,
            stt_cost_usd: stt,
            ..Default::default()
        }
    }

    #[test]
    fn append_and_snapshot_round_trips() {
        let (_d, s) = open_temp();
        s.append("hello".into(), "Hello.".into(), Some("Default".into()), cost(1.0, 0.001));
        s.append("world".into(), "World!".into(), None, cost(2.0, 0.002));
        let entries = s.snapshot();
        assert_eq!(entries.len(), 2);
        // Newest first; with same-second timestamps the secondary id-DESC
        // ordering keeps the output deterministic.
        assert!(entries.iter().any(|e| e.final_text == "World!"));
        assert!(entries.iter().any(|e| e.preset_name.as_deref() == Some("Default")));
    }

    #[test]
    fn no_cap_keeps_arbitrarily_many_entries() {
        let (_d, s) = open_temp();
        for i in 0..500 {
            s.append(format!("r{i}"), format!("f{i}"), None, CostInfo::default());
        }
        assert_eq!(s.snapshot().len(), 500);
    }

    #[test]
    fn delete_removes_only_target() {
        let (_d, s) = open_temp();
        s.append("a".into(), "a".into(), None, CostInfo::default());
        s.append("b".into(), "b".into(), None, CostInfo::default());
        let snap = s.snapshot();
        let target = &snap[0];
        s.delete(&target.id);
        let after = s.snapshot();
        assert_eq!(after.len(), 1);
        assert!(after.iter().all(|e| e.id != target.id));
    }

    #[test]
    fn clear_empties_table() {
        let (_d, s) = open_temp();
        s.append("a".into(), "a".into(), None, CostInfo::default());
        s.append("b".into(), "b".into(), None, CostInfo::default());
        s.clear();
        assert_eq!(s.snapshot().len(), 0);
    }

    #[test]
    fn migrates_legacy_json_and_renames_file() {
        let dir = TempDir::new().unwrap();
        let json = dir.path().join("history.json");
        let db = dir.path().join("history.db");
        // Minimal legacy payload — older fields only, exercising serde
        // defaults for everything we added later.
        let payload = r#"{"entries":[
            {"id":"a","timestamp":1700000000,"raw":"r","final_text":"f","preset_name":null}
        ]}"#;
        std::fs::write(&json, payload).unwrap();

        let store = HistoryStore::open_at(&db, Some(&json)).unwrap();
        let snap = store.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].final_text, "f");

        // Original file has been renamed; second open is a no-op import.
        assert!(!json.exists());
        assert!(dir.path().join("history.json.migrated").exists());

        drop(store);
        let store2 = HistoryStore::open_at(&db, Some(&json)).unwrap();
        assert_eq!(store2.snapshot().len(), 1);
    }

    #[test]
    fn append_tts_round_trips_with_kind_marker() {
        let (_d, s) = open_temp();
        s.append("plain".into(), "Plain.".into(), None, CostInfo::default());
        s.append_tts(TtsMeta {
            text: "hello world".into(),
            chars: 11,
            voice: "alloy".into(),
            model: "gpt-4o-mini-tts".into(),
            cost_usd: 0.000165,
            bytes_received: 4096,
        });

        let snap = s.snapshot();
        assert_eq!(snap.len(), 2);

        let dictation = snap.iter().find(|e| e.kind == HistoryKind::Dictation).unwrap();
        assert_eq!(dictation.final_text, "Plain.");
        assert!(dictation.tts_chars.is_none());

        let tts = snap.iter().find(|e| e.kind == HistoryKind::Tts).unwrap();
        assert_eq!(tts.tts_chars, Some(11));
        assert_eq!(tts.tts_voice.as_deref(), Some("alloy"));
        assert_eq!(tts.tts_model.as_deref(), Some("gpt-4o-mini-tts"));
        assert!((tts.tts_cost_usd.unwrap() - 0.000165).abs() < 1e-9);
        assert_eq!(tts.bytes_received, 4096);
        assert_eq!(tts.final_text, "hello world");
    }

    #[test]
    fn schema_migration_is_idempotent_on_existing_db() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("history.db");
        // First open: applies fresh schema with new columns.
        {
            let s = HistoryStore::open_at(&db_path, None).unwrap();
            s.append("a".into(), "a".into(), None, CostInfo::default());
        }
        // Second open: ALTER TABLE ADD COLUMN must not fail on already-present columns.
        let s = HistoryStore::open_at(&db_path, None).unwrap();
        assert_eq!(s.snapshot().len(), 1);
        assert_eq!(s.snapshot()[0].kind, HistoryKind::Dictation);
    }
}
