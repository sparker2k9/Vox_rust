//! A small pool of chunk-meshing worker threads.
//!
//! The main thread snapshots a chunk's 3×3 neighbourhood (cheap: `Arc`
//! handles) and hands it to a worker, which builds the vertex/index data
//! with no shared mutable state. Results come back over a channel and are
//! uploaded incrementally, so a slow chunk never stalls a frame.
//!
//! Every job carries a generation number; a result whose generation is
//! older than the newest queued job for that chunk is discarded. That is
//! what keeps a stale mesh from overwriting a newer one when a block
//! changes mid-build.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::thread;

use mc_render::{mesh_neighbourhood, Atlas, BlockTable, MeshData, Neighbourhood};

struct Job {
    key: (i32, i32),
    generation: u64,
    hood: Neighbourhood,
}

/// Handle to the worker pool. Dropping it stops the workers.
pub struct MeshPool {
    jobs: Sender<Job>,
    results: Receiver<((i32, i32), u64, MeshData)>,
    /// Newest generation submitted per chunk; older results are dropped.
    newest: HashMap<(i32, i32), u64>,
    /// Jobs queued or running per chunk.
    pending: HashMap<(i32, i32), usize>,
    next_generation: u64,
    in_flight: usize,
}

impl MeshPool {
    /// Starts `threads` workers (at least one) sharing the atlas and block
    /// table.
    pub fn new(atlas: Arc<Atlas>, table: Arc<BlockTable>, threads: usize) -> MeshPool {
        let threads = threads.max(1);
        let (job_tx, job_rx) = std::sync::mpsc::channel::<Job>();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let job_rx = Arc::new(std::sync::Mutex::new(job_rx));
        for index in 0..threads {
            let receiver = Arc::clone(&job_rx);
            let sender = result_tx.clone();
            let atlas = Arc::clone(&atlas);
            let table = Arc::clone(&table);
            let spawned = thread::Builder::new()
                .name(format!("horizon-mesh-{index}"))
                .spawn(move || loop {
                    let job = {
                        let guard = match receiver.lock() {
                            Ok(guard) => guard,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        guard.recv()
                    };
                    let Ok(job) = job else { return };
                    let mesh = mesh_neighbourhood(&atlas, &table, &job.hood);
                    if sender.send((job.key, job.generation, mesh)).is_err() {
                        return;
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "cannot start mesh worker");
            }
        }
        MeshPool {
            jobs: job_tx,
            results: result_rx,
            newest: HashMap::new(),
            pending: HashMap::new(),
            next_generation: 1,
            in_flight: 0,
        }
    }

    /// Queues a chunk for (re)meshing and returns the job generation.
    pub fn submit(&mut self, hood: Neighbourhood, key: (i32, i32)) -> u64 {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1);
        self.newest.insert(key, generation);
        *self.pending.entry(key).or_insert(0) += 1;
        self.in_flight += 1;
        if self
            .jobs
            .send(Job {
                key,
                generation,
                hood,
            })
            .is_err()
        {
            tracing::warn!("mesh workers are gone");
            self.in_flight = self.in_flight.saturating_sub(1);
            self.decrement_pending(key);
        }
        generation
    }

    /// Drains finished meshes, dropping superseded results.
    pub fn poll(&mut self) -> Vec<((i32, i32), MeshData)> {
        let mut done = Vec::new();
        while let Ok((key, generation, mesh)) = self.results.try_recv() {
            self.in_flight = self.in_flight.saturating_sub(1);
            self.decrement_pending(key);
            if self.newest.get(&key).copied() == Some(generation) {
                done.push((key, mesh));
            }
        }
        done
    }

    fn decrement_pending(&mut self, key: (i32, i32)) {
        if let Some(count) = self.pending.get_mut(&key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.pending.remove(&key);
            }
        }
    }

    /// Number of jobs queued or running.
    pub fn queued(&self) -> usize {
        self.in_flight
    }

    /// Forgets a chunk (it was unloaded). Late results are discarded.
    pub fn forget(&mut self, key: (i32, i32)) {
        self.newest.remove(&key);
    }
}
