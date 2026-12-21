use super::{CpuMemoryWriteEnvelope, DeviceSubmission, ExecutionError, Executor, Report};
use gpu_v2::system::functional::{BatchStats, PotentialWrites, WriteSet};
use std::{
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread::{self, JoinHandle},
    time::Instant,
};

/// Host measurements for one functional-GPU worker.
#[derive(Clone, Debug, Default)]
pub struct GpuWorkerStats {
    pub submissions: u64,
    pub completed: u64,
    pub snapshot_ns: u64,
    pub preflight_ns: u64,
    pub execute_ns: u64,
    pub wait_ns: u64,
    pub merge_ns: u64,
    pub merged_words: u64,
    pub polls: u64,
    pub busy_polls: u64,
    pub guard_waits: u64,
    pub raster_batches: u64,
    pub last_batch: BatchStats,
}

struct Request {
    executor: Box<Executor>,
    submission: DeviceSubmission,
    snapshot: Vec<u16>,
    writes: WriteSet,
}

pub(super) struct Completion {
    executor: Box<Executor>,
    pub result: Result<Report, ExecutionError>,
    execute_ns: u64,
    batch: BatchStats,
    snapshot: Vec<u16>,
    writes: WriteSet,
}

pub(super) struct Worker {
    // Checkpoints can fork the idle executor, including uploaded geometry.
    executor: Option<Box<Executor>>,
    request: Option<Sender<Request>>,
    result: Receiver<Completion>,
    thread: Option<JoinHandle<()>>,
    snapshot: Vec<u16>,
    writes: WriteSet,
    pub potential: PotentialWrites,
    pub envelope: CpuMemoryWriteEnvelope,
    pub stats: GpuWorkerStats,
}

impl Worker {
    pub fn fork(&self) -> Self {
        let mut worker = Self::new();
        worker.executor = Some(self.executor.as_ref().expect("idle worker").clone());
        worker.stats = self.stats.clone();
        worker
    }

    pub fn new() -> Self {
        let (request, jobs) = mpsc::channel::<Request>();
        let (results, result) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("20K functional GPU".into())
            .spawn(move || {
                while let Ok(Request {
                    mut executor,
                    submission,
                    mut snapshot,
                    mut writes,
                }) = jobs.recv()
                {
                    let start = Instant::now();
                    let result =
                        executor.execute_tracking_writes(&mut snapshot, submission, &mut writes);
                    let execute_ns = nanos(start);
                    let batch = executor.batch_stats().clone();
                    if results
                        .send(Completion {
                            executor,
                            result,
                            execute_ns,
                            batch,
                            snapshot,
                            writes,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .expect("spawn functional GPU worker");
        Self {
            executor: Some(Box::default()),
            request: Some(request),
            result,
            thread: Some(thread),
            snapshot: Vec::new(),
            writes: WriteSet::default(),
            potential: PotentialWrites::default(),
            envelope: CpuMemoryWriteEnvelope::default(),
            stats: GpuWorkerStats::default(),
        }
    }

    pub fn submit(&mut self, memory: &[u16], submission: DeviceSubmission) {
        let start = Instant::now();
        if self.snapshot.len() == memory.len() {
            self.snapshot.copy_from_slice(memory);
        } else {
            self.snapshot.clear();
            self.snapshot.extend_from_slice(memory);
        }
        self.stats.snapshot_ns += nanos(start);

        let start = Instant::now();
        self.potential = PotentialWrites::for_submission(&self.snapshot, submission);
        self.envelope.set(self.potential.envelope());
        self.stats.preflight_ns += nanos(start);

        self.request
            .as_ref()
            .unwrap()
            .send(Request {
                executor: self.executor.take().expect("idle worker"),
                submission,
                snapshot: std::mem::take(&mut self.snapshot),
                writes: std::mem::take(&mut self.writes),
            })
            .expect("functional GPU worker request");
        self.stats.submissions += 1;
    }

    pub fn poll(&mut self) -> Option<Completion> {
        self.stats.polls += 1;
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => {
                self.stats.busy_polls += 1;
                None
            }
            Err(TryRecvError::Disconnected) => panic!("functional GPU worker disconnected"),
        }
    }

    pub fn wait(&mut self) -> Completion {
        let start = Instant::now();
        let result = self.result.recv().expect("functional GPU worker result");
        self.stats.wait_ns += nanos(start);
        result
    }

    pub fn merge(
        &mut self,
        memory: &mut [u16],
        completion: Completion,
    ) -> Result<Report, ExecutionError> {
        let start = Instant::now();
        let words = completion.writes.merge(&completion.snapshot, memory);
        self.stats.merge_ns += nanos(start);
        self.stats.merged_words += words as u64;
        self.stats.execute_ns += completion.execute_ns;
        self.stats.raster_batches += completion.batch.applied as u64;
        self.stats.completed += 1;
        self.stats.last_batch = completion.batch;
        self.executor = Some(completion.executor);
        self.snapshot = completion.snapshot;
        self.writes = completion.writes;
        self.potential = PotentialWrites::default();
        self.envelope.set(None);
        completion.result
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.request.take());
        if let Some(thread) = self.thread.take() {
            // Any final result can still be sent to the receiver owned by self.
            let _ = thread.join();
        }
    }
}

fn nanos(start: Instant) -> u64 {
    start.elapsed().as_nanos() as u64
}
