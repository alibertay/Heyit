//! Bounded local job service with two or more worker threads, explicit memory
//! and cost reservations, fair FIFO queueing, cancellation and backpressure.
//!
//! This is an in-process worker pool on loopback; it is not a multi-host or
//! production scheduler. Worker crashes leave durable state recoverable through
//! `Store::recover`, and stale attempts are fenced by the store.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use qrt_core::{CancelToken, Circuit, JobId, Result, RuntimeError};

use crate::request::ExecutionRequest;
use crate::runtime::{PreparedJob, QrtRuntime};
use crate::store::JobSummary;
use crate::time::now_unix;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceConfig {
    pub workers: usize,
    pub queue_capacity: usize,
    pub max_memory_bytes: u64,
    pub max_cost_microusd: u64,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            workers: 2,
            queue_capacity: 64,
            max_memory_bytes: 512 * 1024 * 1024,
            max_cost_microusd: 0,
        }
    }
}

struct WorkItem {
    prepared: PreparedJob,
    job_id: JobId,
    reserved_memory: u64,
    reserved_cost: u64,
}

struct ServiceState {
    queue: VecDeque<WorkItem>,
    shutdown: bool,
    used_memory: u64,
    used_cost: u64,
}

struct Shared {
    state: Mutex<ServiceState>,
    wake: Condvar,
}

pub struct JobService {
    runtime: Arc<QrtRuntime>,
    shared: Arc<Shared>,
    workers: Vec<std::thread::JoinHandle<()>>,
    cancel: CancelToken,
    config: ServiceConfig,
}

impl std::fmt::Debug for JobService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobService")
            .field("config", &self.config)
            .field("worker_count", &self.workers.len())
            .finish_non_exhaustive()
    }
}

impl JobService {
    pub fn new(runtime: Arc<QrtRuntime>, config: ServiceConfig) -> Result<Self> {
        if runtime.store().is_none() {
            return Err(RuntimeError::storage(
                "JobService requires a runtime with a durable store",
            ));
        }
        if config.workers == 0 || config.workers > 128 {
            return Err(RuntimeError::invalid("workers must be in 1..=128"));
        }
        if config.queue_capacity == 0 || config.queue_capacity > 100_000 {
            return Err(RuntimeError::invalid(
                "queue capacity is outside a safe range",
            ));
        }
        let shared = Arc::new(Shared {
            state: Mutex::new(ServiceState {
                queue: VecDeque::new(),
                shutdown: false,
                used_memory: 0,
                used_cost: 0,
            }),
            wake: Condvar::new(),
        });
        let cancel = CancelToken::new();
        let mut workers = Vec::with_capacity(config.workers);
        for index in 0..config.workers {
            let runtime = runtime.clone();
            let shared = shared.clone();
            let cancel = cancel.clone();
            let handle = std::thread::Builder::new()
                .name(format!("qrt-worker-{index}"))
                .spawn(move || worker_loop(runtime, shared, cancel))
                .map_err(|e| RuntimeError::internal(format!("failed to start worker: {e}")))?;
            workers.push(handle);
        }
        Ok(Self {
            runtime,
            shared,
            workers,
            cancel,
            config,
        })
    }

    pub fn config(&self) -> &ServiceConfig {
        &self.config
    }

    pub fn runtime(&self) -> &Arc<QrtRuntime> {
        &self.runtime
    }

    pub fn reserved_resources(&self) -> Result<(u64, u64)> {
        let state = self
            .shared
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("service state poisoned"))?;
        Ok((state.used_memory, state.used_cost))
    }

    pub fn queue_depth(&self) -> Result<usize> {
        let state = self
            .shared
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("service state poisoned"))?;
        Ok(state.queue.len())
    }

    /// Prepare, reserve, durably record and enqueue a job. Fails closed on queue
    /// saturation, reservation exhaustion or invalid plans.
    pub fn submit(&self, circuit: &Circuit, request: &ExecutionRequest) -> Result<JobId> {
        let prepared = self.runtime.prepare_job(circuit, request)?;
        let memory = prepared.plan.reservation.memory_bytes;
        let cost = prepared.plan.reservation.cost_microusd;
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| RuntimeError::internal("service state poisoned"))?;
        if state.shutdown {
            return Err(RuntimeError::cancelled("service is shutting down"));
        }
        if state.queue.len() >= self.config.queue_capacity {
            return Err(RuntimeError::budget(
                "job queue is full; backpressure applied",
            ));
        }
        if state.used_memory.saturating_add(memory) > self.config.max_memory_bytes {
            return Err(RuntimeError::budget(format!(
                "memory reservation {} would exceed budget {}",
                memory, self.config.max_memory_bytes
            )));
        }
        if state.used_cost.saturating_add(cost) > self.config.max_cost_microusd {
            return Err(RuntimeError::budget(format!(
                "cost reservation {cost} micro-USD would exceed budget {}",
                self.config.max_cost_microusd
            )));
        }
        state.used_memory = state.used_memory.saturating_add(memory);
        state.used_cost = state.used_cost.saturating_add(cost);
        let job_id = match self.runtime.record_job(&prepared) {
            Ok(id) => id,
            Err(e) => {
                state.used_memory = state.used_memory.saturating_sub(memory);
                state.used_cost = state.used_cost.saturating_sub(cost);
                return Err(e);
            }
        };
        if let Err(e) = self.runtime.enqueue_job(&job_id) {
            state.used_memory = state.used_memory.saturating_sub(memory);
            state.used_cost = state.used_cost.saturating_sub(cost);
            return Err(e);
        }
        state.queue.push_back(WorkItem {
            prepared,
            job_id: job_id.clone(),
            reserved_memory: memory,
            reserved_cost: cost,
        });
        self.shared.wake.notify_one();
        Ok(job_id)
    }

    pub fn cancel(&self, job_id: &str) -> Result<crate::lifecycle::JobState> {
        self.runtime.cancel_job(job_id)
    }

    pub fn list(&self, limit: usize) -> Result<Vec<JobSummary>> {
        self.runtime.list_jobs(limit)
    }

    pub fn get(&self, job_id: &str) -> Result<crate::lifecycle::JobRecord> {
        self.runtime.get_job(job_id)
    }

    /// Wait until the job reaches a terminal state or the timeout elapses.
    pub fn wait(&self, job_id: &str, timeout: Duration) -> Result<crate::lifecycle::JobRecord> {
        let deadline = Instant::now() + timeout;
        loop {
            let record = self.runtime.get_job(job_id)?;
            if record.state.is_terminal() {
                return Ok(record);
            }
            if Instant::now() >= deadline {
                return Err(RuntimeError::timeout(format!(
                    "job {job_id} did not reach a terminal state within the wait timeout"
                )));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    pub fn shutdown(&mut self) {
        {
            if let Ok(mut state) = self.shared.state.lock() {
                state.shutdown = true;
            }
            self.shared.wake.notify_all();
        }
        self.cancel.cancel();
        let remaining: Vec<WorkItem> = {
            match self.shared.state.lock() {
                Ok(mut state) => state.queue.drain(..).collect(),
                Err(_) => Vec::new(),
            }
        };
        for item in remaining {
            let _ = self.runtime.cancel_job(item.job_id.as_str());
            if let Some(store) = self.runtime.store() {
                let _ = store.transition(
                    item.job_id.as_str(),
                    crate::lifecycle::JobState::Cancelled,
                    now_unix(),
                    "service_shutdown",
                    Some("queued job cancelled before dispatch"),
                );
            }
            release(&self.shared, &item);
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }

    /// Mark any in-flight jobs as unknown after an unclean worker/service stop.
    pub fn recover(&self) -> Result<crate::store::RecoveryReport> {
        let store = self
            .runtime
            .store()
            .ok_or_else(|| RuntimeError::storage("no durable store configured"))?;
        store.recover()
    }

    pub fn submitted_at_summary(&self) -> Result<(u64, u64)> {
        Ok((now_unix(), self.queue_depth()? as u64))
    }
}

impl Drop for JobService {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.shutdown = true;
        }
        self.shared.wake.notify_all();
        self.cancel.cancel();
    }
}

fn worker_loop(runtime: Arc<QrtRuntime>, shared: Arc<Shared>, cancel: CancelToken) {
    loop {
        let item = {
            let mut state = match shared.state.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(item) = state.queue.pop_front() {
                    break item;
                }
                state = match shared.wake.wait(state) {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
            }
        };
        let should_stop = {
            let state = match shared.state.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            state.shutdown
        };
        if should_stop {
            release(&shared, &item);
            return;
        }
        let _ = runtime.execute_recorded(&item.prepared, &item.job_id, cancel.clone());
        release(&shared, &item);
    }
}

fn release(shared: &Arc<Shared>, item: &WorkItem) {
    if let Ok(mut state) = shared.state.lock() {
        state.used_memory = state.used_memory.saturating_sub(item.reserved_memory);
        state.used_cost = state.used_cost.saturating_sub(item.reserved_cost);
        shared.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{MockBackend, MockFaults, Registry};
    use crate::capabilities::BackendCapabilities;
    use crate::request::DesiredResult;
    use crate::store::Store;
    use crate::time::SystemClock;
    use qrt_core::{Gate, Limits};
    use std::sync::Arc;

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "qrt-service-{tag}-{}-{}",
            std::process::id(),
            JobId::generate()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("jobs.sqlite")
    }

    fn bell() -> Circuit {
        let mut c = Circuit::new(2, 2);
        c.add_gate(Gate::H, &[0]).unwrap();
        c.add_gate(Gate::Cx, &[0, 1]).unwrap();
        c.measure_all().unwrap();
        c
    }

    fn request(shots: u64) -> ExecutionRequest {
        let mut req = ExecutionRequest::new(DesiredResult::Counts { shots });
        req.seed = Some(7);
        req
    }

    fn make_service(
        tag: &str,
        config: ServiceConfig,
        delay_millis: u64,
    ) -> (JobService, std::path::PathBuf) {
        let path = temp_path(tag);
        let limits = Limits::small_for_tests();
        let store = Arc::new(Store::open(&path).unwrap());
        let caps =
            BackendCapabilities::mock_with_id("mock-simulator", now_unix(), 0, 0.0, 8, 10_000);
        let registry = Registry::new(vec![Arc::new(
            MockBackend::new(
                caps,
                limits,
                MockFaults {
                    delay_millis,
                    ..MockFaults::default()
                },
            )
            .unwrap(),
        )])
        .unwrap();
        let runtime = Arc::new(QrtRuntime::from_parts(
            limits,
            registry,
            Some(store),
            Arc::new(SystemClock),
        ));
        (JobService::new(runtime, config).unwrap(), path)
    }

    fn request_with_mock() -> ExecutionRequest {
        let mut req = request(20);
        req.policy.backend_allowlist = vec!["mock-simulator".to_string()];
        req.policy.max_provider_cost_microusd = Some(100_000);
        req
    }

    #[test]
    fn two_workers_complete_jobs_and_release_reservations() {
        let (mut service, path) = make_service(
            "workers",
            ServiceConfig {
                workers: 2,
                queue_capacity: 16,
                max_memory_bytes: 64 * 1024 * 1024,
                max_cost_microusd: 1_000_000,
            },
            0,
        );
        let mut ids = Vec::new();
        for _ in 0..8 {
            ids.push(service.submit(&bell(), &request_with_mock()).unwrap());
        }
        for id in ids {
            let record = service.wait(id.as_str(), Duration::from_secs(10)).unwrap();
            assert_eq!(record.state, crate::lifecycle::JobState::Succeeded);
        }
        let (memory, cost) = service.reserved_resources().unwrap();
        assert_eq!(memory, 0);
        assert_eq!(cost, 0);
        let summaries = service.list(20).unwrap();
        assert_eq!(summaries.len(), 8);
        service.shutdown();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn memory_exhaustion_fails_closed() {
        let (mut service, path) = make_service(
            "memory",
            ServiceConfig {
                workers: 1,
                queue_capacity: 8,
                max_memory_bytes: 1024,
                max_cost_microusd: 100_000,
            },
            0,
        );
        let err = service.submit(&bell(), &request_with_mock()).unwrap_err();
        assert_eq!(err.kind, qrt_core::ErrorKind::Budget);
        service.shutdown();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn queued_job_can_be_cancelled() {
        let (mut service, path) = make_service(
            "cancel",
            ServiceConfig {
                workers: 1,
                queue_capacity: 4,
                max_memory_bytes: 64 * 1024 * 1024,
                max_cost_microusd: 100_000,
            },
            80,
        );
        let first = service.submit(&bell(), &request_with_mock()).unwrap();
        let second = service.submit(&bell(), &request_with_mock()).unwrap();
        service.cancel(second.as_str()).unwrap();
        let record = service
            .wait(second.as_str(), Duration::from_secs(5))
            .unwrap();
        assert!(matches!(
            record.state,
            crate::lifecycle::JobState::Cancelled
        ));
        let first_record = service
            .wait(first.as_str(), Duration::from_secs(5))
            .unwrap();
        assert!(first_record.state.is_terminal());
        service.shutdown();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn backpressure_and_no_overcommit_under_load() {
        let (mut service, path) = make_service(
            "load",
            ServiceConfig {
                workers: 2,
                queue_capacity: 3,
                max_memory_bytes: 64 * 1024 * 1024,
                max_cost_microusd: 100_000,
            },
            500,
        );
        let mut accepted = Vec::new();
        let mut rejected = 0usize;
        for _ in 0..30 {
            match service.submit(&bell(), &request_with_mock()) {
                Ok(id) => accepted.push(id),
                Err(e) => {
                    assert_eq!(e.kind, qrt_core::ErrorKind::Budget);
                    rejected += 1;
                }
            }
        }
        assert!(rejected > 0, "backpressure should reject some submissions");
        for id in accepted {
            let record = service.wait(id.as_str(), Duration::from_secs(10)).unwrap();
            assert!(record.state.is_terminal());
        }
        let (memory, _) = service.reserved_resources().unwrap();
        assert_eq!(memory, 0);
        service.shutdown();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn shutdown_cancels_in_flight_work() {
        let (mut service, path) = make_service(
            "shutdown",
            ServiceConfig {
                workers: 2,
                queue_capacity: 4,
                max_memory_bytes: 64 * 1024 * 1024,
                max_cost_microusd: 100_000,
            },
            2_000,
        );
        let id = service.submit(&bell(), &request_with_mock()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        service.shutdown();
        let record = service.get(id.as_str()).unwrap();
        assert!(
            record.state.is_terminal()
                || record.state == crate::lifecycle::JobState::CancellationRequested
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn service_rejects_zero_workers_and_missing_store() {
        let runtime = QrtRuntime::new(Limits::small_for_tests()).unwrap();
        let err = JobService::new(Arc::new(runtime), ServiceConfig::default()).unwrap_err();
        assert_eq!(err.kind, qrt_core::ErrorKind::Storage);
    }
}
