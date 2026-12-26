// SPDX-License-Identifier: GPL-3.0-only
use super::{CsvLayout, Map, Value};
use crate::i18n::{is_english, tr};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::{
    Arc, OnceLock,
    mpsc::{self, Receiver, SyncSender, TrySendError},
};
use std::thread::{self, JoinHandle};

const QUEUE_CAPACITY: usize = 32;
fn writer_stopped() -> String {
    tr(
        "CSV 后台写入意外终止，部分样本可能缺失。",
        "The CSV writer stopped unexpectedly. Some samples may be missing.",
    )
    .into()
}

struct Sample {
    telemetry: Map<String, Value>,
    devices: Option<Map<String, Value>>,
}

/// Writes CSV records on a worker thread in the order they are accepted.
pub struct Recorder {
    /// The fixed CSV header selected at startup.
    pub fieldnames: Vec<String>,
    // Dropping the sender before the completion closes the input before joining.
    sender: SyncSender<Sample>,
    completion: RecordingCompletion,
    error: Arc<OnceLock<String>>,
}

impl Recorder {
    /// Starts the worker. Observe file and header errors through [Self::error],
    /// [Self::write] or the handle returned by [Self::finish].
    pub fn new(
        path: &Path,
        sample: &Map<String, Value>,
        devices: Option<&Map<String, Value>>,
    ) -> Result<Self, String> {
        let path = path.to_owned();
        Self::start(
            CsvLayout::new(sample, devices),
            QUEUE_CAPACITY,
            move || File::create(path),
            |file| file.sync_data(),
        )
    }

    fn start<W: Write>(
        layout: CsvLayout,
        capacity: usize,
        open: impl FnOnce() -> io::Result<W> + Send + 'static,
        sync: impl FnOnce(&mut W) -> io::Result<()> + Send + 'static,
    ) -> Result<Self, String> {
        let fieldnames = layout.fieldnames.clone();
        let (sender, receiver) = mpsc::sync_channel(capacity);
        let error = Arc::new(OnceLock::new());
        let worker_error = error.clone();
        let worker = thread::Builder::new()
            .name("corepilot-csv".into())
            .spawn(move || {
                let result = write_csv(layout, &receiver, open, sync);
                if let Err(message) = &result {
                    let _ = worker_error.set(message.clone());
                }
                result
            })
            .map_err(|error| {
                io_message(
                    "无法启动 CSV 后台写入",
                    "Could not start the CSV writer",
                    error,
                )
            })?;
        Ok(Self {
            fieldnames,
            sender,
            completion: RecordingCompletion {
                worker: Some(worker),
                result: None,
            },
            error,
        })
    }

    /// Enqueues one sample without waiting for disk I/O. A full queue rejects
    /// this sample. Previously accepted samples remain queued for writing.
    pub fn write(
        &mut self,
        sample: &Map<String, Value>,
        devices: Option<&Map<String, Value>>,
    ) -> Result<(), String> {
        if let Some(error) = self.error() {
            return Err(error);
        }
        match self.sender.try_send(Sample {
            telemetry: sample.clone(),
            devices: devices.cloned(),
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(tr(
                "CSV 写入队列已满，本次样本未记录。",
                "The CSV queue is full. This sample was not recorded.",
            )
            .into()),
            Err(TrySendError::Disconnected(_)) => Err(self.error().unwrap_or_else(writer_stopped)),
        }
    }

    /// Reports a background I/O error, including when new samples are paused.
    pub fn error(&self) -> Option<String> {
        let stopped = self
            .completion
            .worker
            .as_ref()
            .is_some_and(JoinHandle::is_finished);
        self.error
            .get()
            .cloned()
            .or_else(|| stopped.then(writer_stopped))
    }

    /// Closes the input immediately. Keep the returned handle while the worker
    /// drains its queue, flushes the file and synchronizes its data to storage.
    ///
    /// The handle can be polled from the UI. Dropping a recorder or completion
    /// handle with unfinished work waits for the worker and logs any failure.
    pub fn finish(self) -> RecordingCompletion {
        drop(self.sender);
        self.completion
    }
}

fn io_message(zh: &str, en: &str, error: io::Error) -> String {
    format!("{} ({error})", tr(zh, en))
}

fn write_csv<W: Write>(
    mut layout: CsvLayout,
    receiver: &Receiver<Sample>,
    open: impl FnOnce() -> io::Result<W>,
    sync: impl FnOnce(&mut W) -> io::Result<()>,
) -> Result<(), String> {
    let file = open()
        .map_err(|error| io_message("无法打开 CSV 文件", "Could not open the CSV file", error))?;
    let mut writer = BufWriter::new(file);
    let result = (|| {
        layout.write_header(&mut writer).map_err(|error| {
            io_message("无法写入 CSV 表头", "Could not write the CSV header", error)
        })?;
        for (index, sample) in receiver.iter().enumerate() {
            layout.write(&mut writer, sample.telemetry, sample.devices).map_err(|error| {
                let row = index + 1;
                if is_english() {
                    format!("Could not write CSV sample {row} ({error}). This sample may be incomplete and later samples were not written.")
                } else {
                    format!("无法写入第 {row} 条 CSV 样本（{error}）。该样本可能不完整，后续样本未写入。")
                }
            })?;
        }
        writer.flush().map_err(|error| {
            io_message(
                "无法写出 CSV 缓冲数据",
                "Could not flush the CSV file",
                error,
            )
        })?;
        sync(writer.get_mut()).map_err(|error| {
            io_message(
                "无法将 CSV 数据同步到存储设备",
                "Could not synchronize the CSV file",
                error,
            )
        })
    })();
    if result.is_err() {
        // Keep the reported failure as the last write attempt.
        let _ = writer.into_parts();
    }
    result
}

/// Result of draining an explicitly stopped recording.
#[must_use = "observe the CSV flush result before announcing that recording has stopped"]
pub struct RecordingCompletion {
    worker: Option<JoinHandle<Result<(), String>>>,
    result: Option<Result<(), String>>,
}

impl RecordingCompletion {
    /// Returns no result while the worker is busy. Once ready, the result
    /// remains available on subsequent calls.
    pub fn poll(&mut self) -> Option<Result<(), String>> {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.join();
        }
        self.result.clone()
    }

    /// Waits for completion. Call outside the UI thread or after its loop exits.
    pub fn wait(mut self) -> Result<(), String> {
        self.join();
        self.result.take().unwrap()
    }

    fn join(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.result = Some(worker.join().unwrap_or_else(|_| Err(writer_stopped())));
        }
    }
}

impl Drop for RecordingCompletion {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.join();
            if let Some(Err(error)) = &self.result {
                log::error!("{error}");
            }
        }
    }
}

#[cfg(test)]
mod tests;
