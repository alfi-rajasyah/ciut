use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::PathBuf,
};

use axum::body::{Body, Bytes};
use chrono::{DateTime, Local};
use futures_util::stream;
use tokio::sync::mpsc;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const CHUNK_BYTES: usize = 64 * 1024;

/// Sends the files as one ZIP. It is made while the browser reads it, so it needs no space.
pub fn body(files: Vec<(String, PathBuf)>) -> Body {
    let (sender, receiver) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        if let Err(error) = write(files, Sender(sender.clone())) {
            // Breaks the connection, so the browser does not save half a ZIP as a complete one.
            let _ = sender.blocking_send(Err(error));
        }
    });
    Body::from_stream(stream::unfold(receiver, |mut receiver| async {
        Some((receiver.recv().await?, receiver))
    }))
}

fn write(files: Vec<(String, PathBuf)>, output: impl Write) -> io::Result<()> {
    let mut zip = ZipWriter::new_stream(BufWriter::with_capacity(CHUNK_BYTES, output));
    for (name, path) in files {
        let metadata = fs::metadata(&path)?;
        let time = metadata
            .modified()
            .ok()
            .and_then(|time| DateTime::<Local>::from(time).naive_local().try_into().ok());
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(metadata.len() >= u64::from(u32::MAX))
            .last_modified_time(time.unwrap_or_default());
        zip.start_file(name, options)?;
        io::copy(&mut File::open(path)?, &mut zip)?;
    }
    zip.finish()?.into_inner().flush()
}

struct Sender(mpsc::Sender<io::Result<Bytes>>);

impl Write for Sender {
    /// Waits while the browser is slow.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0
            .blocking_send(Ok(Bytes::copy_from_slice(buffer)))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
