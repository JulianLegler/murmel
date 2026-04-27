use std::path::PathBuf;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

pub fn init(verbose: bool) -> anyhow::Result<()> {
    let log_dir = log_dir()?;
    std::fs::create_dir_all(&log_dir)?;
    let file = RollingFileAppender::builder()
        .rotation(Rotation::NEVER)
        .filename_prefix("whisper")
        .filename_suffix("log")
        .max_log_files(5)
        .build(&log_dir)?;

    let level = if verbose { "debug" } else { "info" };
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("whisper={level},whisper_lib={level}")));

    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::Layer::new().with_writer(file).with_ansi(false))
        .with(fmt::Layer::new().with_writer(std::io::stderr))
        .init();
    Ok(())
}

pub fn log_dir() -> anyhow::Result<PathBuf> {
    let base = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no APPDATA"))?;
    Ok(base.join("whisper").join("logs"))
}
