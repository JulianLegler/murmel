use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

pub fn init(verbose: bool) -> anyhow::Result<()> {
    let log_dir = log_dir()?;
    std::fs::create_dir_all(&log_dir)?;
    let log_path = log_dir.join("whisper.log");

    // Write a startup marker via plain std::fs so we can prove the file path
    // works even if tracing is misconfigured.
    {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)?;
        writeln!(
            f,
            "--- whisper start {} ---",
            chrono::Utc::now().to_rfc3339()
        )
        .ok();
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let writer = SyncFileWriter(Mutex::new(file));

    let level = if verbose { "debug" } else { "info" };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        // Permissive default: capture warnings/info from everything in our crates,
        // and warnings from third-party crates so we see hotkey/audio errors.
        EnvFilter::new(format!("info,whisper_lib={level},whisper={level}"))
    });

    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::Layer::new().with_writer(writer).with_ansi(false))
        .with(fmt::Layer::new().with_writer(std::io::stderr))
        .init();
    Ok(())
}

struct SyncFileWriter(Mutex<File>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SyncFileWriter {
    type Writer = SyncFileGuard<'a>;
    fn make_writer(&'a self) -> Self::Writer {
        SyncFileGuard(self.0.lock().unwrap())
    }
}

pub struct SyncFileGuard<'a>(std::sync::MutexGuard<'a, File>);

impl<'a> Write for SyncFileGuard<'a> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.0.write(buf)?;
        self.0.flush()?;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

pub fn log_dir() -> anyhow::Result<PathBuf> {
    let base = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no APPDATA"))?;
    Ok(base.join("whisper").join("logs"))
}
