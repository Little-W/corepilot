// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use serde_json::json;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(3);

fn sample(timestamp: &str) -> Map<String, Value> {
    json!({"timestamp": timestamp, "mhz": 4200})
        .as_object()
        .unwrap()
        .clone()
}

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<Vec<u8>>>);

impl Write for Memory {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Memory {
    fn timestamps(&self) -> Vec<String> {
        let bytes = self.0.lock().unwrap();
        let csv = std::str::from_utf8(&bytes).unwrap();
        assert!(csv.starts_with("\u{feff}timestamp,mhz,load,temp,"));
        csv.lines()
            .skip(1)
            .map(|line| line.split_once(',').unwrap().0.to_owned())
            .collect()
    }
}

#[test]
fn opening_the_file_does_not_block_start_or_the_first_sample() {
    let memory = Memory::default();
    let writer = memory.clone();
    let (release_tx, release_rx) = mpsc::channel();
    let (ui_tx, ui_rx) = mpsc::channel();
    let ui = thread::spawn(move || {
        let mut recorder = Recorder::start(
            CsvLayout::new(&sample("first"), None),
            1,
            move || {
                release_rx.recv().map_err(io::Error::other)?;
                Ok(writer)
            },
            |_| Ok(()),
        )
        .unwrap();
        recorder.write(&sample("first"), None).unwrap();
        let _ = ui_tx.send(recorder.finish());
    });
    let result = ui_rx.recv_timeout(TIMEOUT);
    release_tx.send(()).unwrap();
    let completion = result.expect("start and enqueue must return before opening the file");
    ui.join().unwrap();
    completion.wait().unwrap();
    assert_eq!(memory.timestamps(), ["first"]);
}

#[test]
fn finishing_writes_samples_in_order_and_syncs_the_file() {
    let memory = Memory::default();
    let writer = memory.clone();
    let recorded = memory.clone();
    let (synced_tx, synced_rx) = mpsc::channel();
    let mut recorder = Recorder::start(
        CsvLayout::new(&sample("first"), None),
        4,
        move || Ok(writer),
        move |_| {
            synced_tx.send(recorded.timestamps()).unwrap();
            Ok(())
        },
    )
    .unwrap();

    for id in ["first", "second", "third"] {
        recorder.write(&sample(id), None).unwrap();
    }
    let mut completion = recorder.finish();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(outcome) = completion.poll() {
            assert_eq!(outcome, Ok(()));
            break;
        }
        assert!(Instant::now() < deadline, "CSV completion was not ready");
        thread::yield_now();
    }
    assert_eq!(completion.poll(), Some(Ok(())));
    assert_eq!(
        synced_rx.recv_timeout(TIMEOUT).unwrap(),
        ["first", "second", "third"]
    );
    assert_eq!(memory.timestamps(), ["first", "second", "third"]);
}

struct SlowWriter {
    memory: Memory,
    entered: mpsc::Sender<()>,
    release: Receiver<()>,
    flushes: usize,
}

impl Write for SlowWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.memory.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        if self.flushes == 2 {
            self.entered.send(()).unwrap();
            self.release.recv().map_err(io::Error::other)?;
        }
        Ok(())
    }
}

#[test]
fn full_queue_rejects_one_sample_and_slow_disk_does_not_block_ui_operations() {
    let memory = Memory::default();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let writer = SlowWriter {
        memory: memory.clone(),
        entered: entered_tx,
        release: release_rx,
        flushes: 0,
    };
    let mut recorder = Recorder::start(
        CsvLayout::new(&sample("first"), None),
        1,
        move || Ok(writer),
        |_| Ok(()),
    )
    .unwrap();
    recorder.write(&sample("first"), None).unwrap();
    entered_rx.recv_timeout(TIMEOUT).unwrap();

    let (ui_tx, ui_rx) = mpsc::channel();
    let ui = thread::spawn(move || {
        let queued = recorder.write(&sample("second"), None);
        let full = recorder.write(&sample("rejected"), None);
        let error = recorder.error();
        let mut completion = recorder.finish();
        let pending = completion.poll();
        let _ = ui_tx.send((queued, full, error, pending, completion));
    });
    let result = ui_rx.recv_timeout(TIMEOUT);
    // Release the simulated disk even if the producer failed to return.
    release_tx.send(()).unwrap();
    let (queued, full, error, pending, completion) =
        result.expect("UI operations must return while the disk is still blocked");
    ui.join().unwrap();
    assert!(queued.is_ok());
    assert_eq!(
        full.unwrap_err(),
        tr(
            "CSV 写入队列已满，本次样本未记录。",
            "The CSV queue is full. This sample was not recorded."
        )
    );
    assert!(error.is_none());
    assert!(pending.is_none());
    completion.wait().unwrap();
    assert_eq!(memory.timestamps(), ["first", "second"]);
}

#[derive(Default)]
struct FailingWriter {
    header_done: bool,
}

impl Write for FailingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.header_done {
            Err(io::Error::other("test disk failure"))
        } else {
            Ok(bytes.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.header_done = true;
        Ok(())
    }
}

#[test]
fn write_failure_is_reported_before_stop_and_by_completion() {
    let mut recorder = Recorder::start(
        CsvLayout::new(&sample("first"), None),
        4,
        || Ok(FailingWriter::default()),
        |_| panic!("a failed recording must not report a successful sync"),
    )
    .unwrap();
    recorder.write(&sample("first"), None).unwrap();

    let deadline = Instant::now() + TIMEOUT;
    let error = loop {
        if let Some(error) = recorder.error() {
            break error;
        }
        assert!(Instant::now() < deadline, "missing asynchronous CSV error");
        thread::yield_now();
    };
    assert!(error.starts_with(tr(
        "无法写入第 1 条 CSV 样本",
        "Could not write CSV sample 1"
    )));
    assert!(error.contains("test disk failure"));
    assert_eq!(recorder.write(&sample("later"), None), Err(error.clone()));
    assert_eq!(recorder.finish().wait(), Err(error));
}

#[test]
fn file_open_and_final_sync_failures_are_reported() {
    let layout = || CsvLayout::new(&sample("first"), None);
    let recorder = Recorder::start(
        layout(),
        1,
        || Err::<io::Sink, _>(io::Error::other("test open failure")),
        |_| Ok(()),
    )
    .unwrap();
    let error = recorder.finish().wait().unwrap_err();
    assert_eq!(
        error,
        tr(
            "无法打开 CSV 文件 (test open failure)",
            "Could not open the CSV file (test open failure)"
        )
    );

    let recorder = Recorder::start(
        layout(),
        1,
        || Ok(io::sink()),
        |_| Err(io::Error::other("test sync failure")),
    )
    .unwrap();
    let error = recorder.finish().wait().unwrap_err();
    assert_eq!(
        error,
        tr(
            "无法将 CSV 数据同步到存储设备 (test sync failure)",
            "Could not synchronize the CSV file (test sync failure)"
        )
    );
}
