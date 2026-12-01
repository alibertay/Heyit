//! HR09 planner/Bell/adaptive attribution. Emits raw JSON on stdout. This is an
//! evidence tool, not a public API and not a hardware benchmark.

use std::time::Instant;

use qrt_core::{CancelToken, Circuit, Gate, Limits};
use qrt_engine::request::{DesiredResult, EstimationMode, ExecutionRequest};
use qrt_engine::{PlanProfile, Planner, PlannerCacheConfig, QrtRuntime, Registry};
use serde_json::{json, Value};

fn percentile(samples: &[f64], fraction: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut ordered = samples.to_vec();
    ordered.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let index = ((ordered.len() as f64 * fraction).ceil() as usize).saturating_sub(1);
    ordered[index.min(ordered.len() - 1)]
}

fn median(samples: &[f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut ordered = samples.to_vec();
    ordered.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let middle = ordered.len() / 2;
    if ordered.len() % 2 == 0 {
        (ordered[middle - 1] + ordered[middle]) / 2.0
    } else {
        ordered[middle]
    }
}

fn stats(samples: &[f64]) -> Value {
    json!({
        "samples": samples.len(),
        "samples_seconds": samples,
        "p50_seconds": median(samples),
        "p95_seconds": percentile(samples, 0.95),
        "min_seconds": samples.iter().copied().reduce(f64::min),
        "max_seconds": samples.iter().copied().reduce(f64::max),
    })
}

fn now_nanos() -> u64 {
    qrt_engine::now_unix()
        .saturating_mul(1_000_000_000)
        .saturating_add(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as u64)
                .unwrap_or(0),
        )
}

fn bell() -> Circuit {
    let qasm = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q;\nbit[2] c;\nh q[0];\ncx q[0], q[1];\nc = measure q;\n";
    qrt_core::qasm::parse_qasm(qasm).expect("valid Bell QASM")
}

fn adaptive_circuit() -> Circuit {
    let mut circuit = Circuit::new(1, 0);
    circuit.add_gate(Gate::H, &[0]).expect("valid gate");
    circuit
}

fn counts_request(shots: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Counts { shots });
    request.seed = Some(42);
    request
}

fn adaptive_request() -> ExecutionRequest {
    let mut request = ExecutionRequest::new(DesiredResult::Expectation {
        observable: qrt_core::PauliSum::parse("Z", 1, None).expect("observable"),
        estimation: EstimationMode::Adaptive {
            epsilon: 0.1,
            confidence: 0.9,
            max_shots: 4096,
            min_shots: 64,
            max_looks: 8,
        },
    });
    request.seed = Some(42);
    request
}

#[derive(Default)]
struct AggregateProfile {
    stages: [u64; 7],
    counters: [u64; 11],
    alternatives: usize,
    cache_hits: u64,
    cache_misses: u64,
    cache_stats: qrt_engine::PlannerCacheStats,
}

impl AggregateProfile {
    fn add(&mut self, profile: &PlanProfile) {
        let stages = &profile.stages;
        self.stages[0] = self.stages[0].saturating_add(stages.validate_nanos);
        self.stages[1] = self.stages[1].saturating_add(stages.compile_nanos);
        self.stages[2] = self.stages[2].saturating_add(stages.registry_probe_nanos);
        self.stages[3] = self.stages[3].saturating_add(stages.cache_lookup_nanos);
        self.stages[4] = self.stages[4].saturating_add(stages.candidate_evaluation_nanos);
        self.stages[5] = self.stages[5].saturating_add(stages.selection_nanos);
        self.stages[6] = self.stages[6].saturating_add(stages.assembly_and_hash_nanos);
        let counters = &profile.counters;
        self.counters[0] = self.counters[0].saturating_add(counters.compilations);
        self.counters[1] = self.counters[1].saturating_add(counters.circuit_hashes);
        self.counters[2] = self.counters[2].saturating_add(counters.request_fingerprints);
        self.counters[3] = self.counters[3].saturating_add(counters.plan_hashes);
        self.counters[4] = self.counters[4].saturating_add(counters.availability_probes);
        self.counters[5] = self.counters[5].saturating_add(counters.backend_support_checks);
        self.counters[6] = self.counters[6].saturating_add(counters.backend_estimates);
        self.counters[7] = self.counters[7].saturating_add(counters.candidate_backends);
        self.counters[8] = self.counters[8].saturating_add(counters.cache_hits);
        self.counters[9] = self.counters[9].saturating_add(counters.cache_misses);
        self.counters[10] = self.counters[10].saturating_add(counters.alternatives as u64);
        self.alternatives = counters.alternatives;
        self.cache_hits = self.cache_hits.saturating_add(counters.cache_hits);
        self.cache_misses = self.cache_misses.saturating_add(counters.cache_misses);
        self.cache_stats = profile.cache.clone();
    }

    fn to_json(&self, plans: usize) -> Value {
        let labels = [
            "validate",
            "compile",
            "registry_probe",
            "cache_lookup",
            "candidate_evaluation",
            "selection",
            "assembly_and_hash",
        ];
        let total: u64 = self.stages.iter().sum();
        let mut stages = serde_json::Map::new();
        for (label, nanos) in labels.iter().zip(self.stages.iter()) {
            stages.insert(
                (*label).to_string(),
                json!({
                    "total_nanos": nanos,
                    "mean_nanos": *nanos as f64 / plans.max(1) as f64,
                    "share": if total == 0 { 0.0 } else { *nanos as f64 / total as f64 },
                }),
            );
        }
        json!({
            "plans": plans,
            "stages": stages,
            "counters": {
                "compilations": self.counters[0],
                "circuit_hashes": self.counters[1],
                "request_fingerprints": self.counters[2],
                "plan_hashes": self.counters[3],
                "availability_probes": self.counters[4],
                "backend_support_checks": self.counters[5],
                "backend_estimates": self.counters[6],
                "candidate_backends": self.counters[7],
                "cache_hits": self.counters[8],
                "cache_misses": self.counters[9],
                "alternative_rows": self.counters[10],
            },
            "last_plan_alternatives": self.alternatives,
            "cache_stats": self.cache_stats,
        })
    }
}

fn profile_planner(
    registry: &Registry,
    circuit: &Circuit,
    request: &ExecutionRequest,
    plans: usize,
    cache_enabled: bool,
    now: u64,
) -> (Value, AggregateProfile) {
    let config = PlannerCacheConfig {
        enabled: cache_enabled,
        ..PlannerCacheConfig::default()
    };
    let planner = Planner::with_cache_config(Limits::default(), config).expect("planner");
    let mut aggregate = AggregateProfile::default();
    let mut samples = Vec::with_capacity(plans);
    for _ in 0..plans {
        let started = Instant::now();
        let (_, profile) = planner
            .plan_profiled(registry, circuit, request, now)
            .expect("plan");
        samples.push(started.elapsed().as_secs_f64());
        aggregate.add(&profile);
    }
    let first_plan = planner
        .plan(registry, circuit, request, now)
        .expect("identity plan");
    let second_plan = planner
        .plan(registry, circuit, request, now)
        .expect("identity plan repeat");
    let first_hash = first_plan.hash().expect("plan hash");
    let stable = first_hash == second_plan.hash().expect("plan hash repeat");
    let mut timing = stats(&samples);
    if let Some(object) = timing.as_object_mut() {
        object.insert("plan_hash_stable".to_string(), json!(stable));
        object.insert("plan_hash".to_string(), json!(first_hash));
    }
    (timing, aggregate)
}

fn runtime_plans(
    runtime: &QrtRuntime,
    circuit: &Circuit,
    request: &ExecutionRequest,
    repeats: usize,
) -> Value {
    let mut samples = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let started = Instant::now();
        for _ in 0..20 {
            runtime.plan(circuit, request).expect("plan");
        }
        samples.push(started.elapsed().as_secs_f64());
    }
    stats(&samples)
}

fn bell_e2e(runtime: &QrtRuntime, repeats: usize) -> Value {
    let circuit = bell();
    let request = counts_request(1000);
    let _ = runtime.run(&circuit, &request).expect("warmup");
    let mut run_samples = Vec::with_capacity(repeats);
    let mut prepare_samples = Vec::with_capacity(repeats);
    let mut execute_samples = Vec::with_capacity(repeats);
    let mut plan_samples = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let prepared = runtime.prepare_job(&circuit, &request).expect("prepare");
        let started = Instant::now();
        let _ = runtime
            .run_prepared(&prepared, CancelToken::new())
            .expect("execute");
        execute_samples.push(started.elapsed().as_secs_f64());

        let started = Instant::now();
        let _ = runtime.prepare_job(&circuit, &request).expect("prepare");
        prepare_samples.push(started.elapsed().as_secs_f64());

        let started = Instant::now();
        let report = runtime.run(&circuit, &request).expect("run");
        report.outcome.validate().expect("valid outcome");
        run_samples.push(started.elapsed().as_secs_f64());

        let started = Instant::now();
        let _plan = runtime.plan(&circuit, &request).expect("plan");
        plan_samples.push(started.elapsed().as_secs_f64());
    }
    json!({
        "run_full": stats(&run_samples),
        "prepare_plan_compile_hash": stats(&prepare_samples),
        "execute_after_prepare": stats(&execute_samples),
        "plan_only": stats(&plan_samples),
    })
}

fn adaptive_e2e(runtime: &QrtRuntime, repeats: usize) -> Value {
    let circuit = adaptive_circuit();
    let request = adaptive_request();
    let _ = runtime.run(&circuit, &request).expect("warmup");
    let mut run_samples = Vec::with_capacity(repeats);
    let mut prepare_samples = Vec::with_capacity(repeats);
    let mut execute_samples = Vec::with_capacity(repeats);
    let mut plan_samples = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let prepared = runtime.prepare_job(&circuit, &request).expect("prepare");
        let started = Instant::now();
        let outcome = runtime
            .run_prepared(&prepared, CancelToken::new())
            .expect("execute");
        outcome.validate().expect("valid outcome");
        execute_samples.push(started.elapsed().as_secs_f64());

        let started = Instant::now();
        let _ = runtime.prepare_job(&circuit, &request).expect("prepare");
        prepare_samples.push(started.elapsed().as_secs_f64());

        let started = Instant::now();
        let report = runtime.run(&circuit, &request).expect("run");
        report.outcome.validate().expect("valid outcome");
        run_samples.push(started.elapsed().as_secs_f64());

        let started = Instant::now();
        let _ = runtime.plan(&circuit, &request).expect("plan");
        plan_samples.push(started.elapsed().as_secs_f64());
    }
    json!({
        "run_full": stats(&run_samples),
        "prepare_plan_compile_hash": stats(&prepare_samples),
        "execute_after_prepare": stats(&execute_samples),
        "plan_only": stats(&plan_samples),
    })
}

fn main() {
    let limits = Limits::default();
    let now = qrt_engine::now_unix();
    let full_registry = Registry::local_v2(&limits, now).expect("local v2 registry");
    let local_registry = Registry::local(&limits, now).expect("local registry");
    let circuit = bell();
    let request = counts_request(1000);

    let (full_off_samples, full_off) =
        profile_planner(&full_registry, &circuit, &request, 50, false, now);
    let (full_on_samples, full_on) =
        profile_planner(&full_registry, &circuit, &request, 50, true, now);
    let (local_off_samples, local_off) =
        profile_planner(&local_registry, &circuit, &request, 50, false, now);

    let runtime = QrtRuntime::new(Limits::default()).expect("runtime");
    runtime.set_planner_cache_enabled(false);
    runtime.clear_planner_cache();
    let plans_off = runtime_plans(&runtime, &circuit, &request, 12);
    let bell_off = bell_e2e(&runtime, 15);
    let adaptive_off = adaptive_e2e(&runtime, 15);
    let cache_off_stats = runtime.planner_cache_stats();

    runtime.set_planner_cache_enabled(true);
    runtime.clear_planner_cache();
    let _ = runtime.plan(&circuit, &request).expect("warm cache");
    let plans_on = runtime_plans(&runtime, &circuit, &request, 12);
    let bell_on = bell_e2e(&runtime, 15);
    let adaptive_on = adaptive_e2e(&runtime, 15);
    let cache_on_stats = runtime.planner_cache_stats();

    let report = json!({
        "schema": "qrt-hr09/1",
        "generated_utc": qrt_engine::unix_to_rfc3339(qrt_engine::now_unix()),
        "source_note": "Actual local in-process measurements; no provider or GPU execution was requested.",
        "environment": {
            "runtime_version": qrt_core::RUNTIME_VERSION,
            "compiler_version": qrt_engine::COMPILER_VERSION,
            "rng": qrt_sim::RNG_ALGORITHM,
            "asm_kernel": qrt_sim::asm_kernel::enabled(),
            "available_parallelism": std::thread::available_parallelism().map(|v| v.get()).unwrap_or(0),
        },
        "profiles": {
            "full_registry_cache_off": {"plan_timing": full_off_samples, "attribution": full_off.to_json(50)},
            "full_registry_cache_on": {"plan_timing": full_on_samples, "attribution": full_on.to_json(50)},
            "local_only_registry_cache_off": {"plan_timing": local_off_samples, "attribution": local_off.to_json(50)},
        },
        "runtime": {
            "cache_off": {
                "planner_20_plans": plans_off,
                "bell_e2e": bell_off,
                "adaptive_e2e": adaptive_off,
                "cache_stats": cache_off_stats,
            },
            "cache_on": {
                "planner_20_plans": plans_on,
                "bell_e2e": bell_on,
                "adaptive_e2e": adaptive_on,
                "cache_stats": cache_on_stats,
            },
        },
        "profile_note_ns": now_nanos(),
        "limitations": [
            "Warm in-process wall time; laptop power/thermal state is uncontrolled.",
            "Stage timings include timer overhead and are descriptive for this host.",
            "No provider or physical QPU work occurred."
        ]
    });
    println!("{}", serde_json::to_string_pretty(&report).expect("json"));
}
