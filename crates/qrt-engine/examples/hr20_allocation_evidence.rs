//! Deterministic HR20 allocation fixtures printed as machine-readable evidence.

use std::collections::BTreeMap;

use qrt_engine::allocation::{
    solve_allocation, AllocationBackend, AllocationObjective, AllocationRequest,
};

#[allow(clippy::too_many_arguments)]
fn backend(
    id: &str,
    activation: u64,
    per_shot: u64,
    min: u64,
    max_per_job: u64,
    max_jobs: u32,
    granularity: u64,
    seconds_per_shot: f64,
) -> AllocationBackend {
    AllocationBackend {
        id: id.to_string(),
        resource_key: id.to_string(),
        available: true,
        activation_microusd: activation,
        per_shot_microusd: per_shot,
        minimum_microusd: 0,
        shot_granularity: granularity,
        min_shots: min,
        max_shots_per_job: max_per_job,
        max_jobs,
        concurrent_slots: max_jobs,
        queue_seconds: 0.0,
        seconds_per_shot,
        bias_abs: Some(0.01),
        uncertainty_per_shot: Some(1.0),
        statistical_source: "declared fixture bias/uncertainty; not fidelity".to_string(),
        price_fresh: true,
        time_known: true,
        quality_error: None,
        quality_confidence: None,
        quality_provenance: "fixture has no declared quality bound".to_string(),
        evidence_class: "synthetic_fixture".to_string(),
    }
}

fn request(objective: AllocationObjective, total: u64, allow_split: bool) -> AllocationRequest {
    AllocationRequest {
        total_shots: total,
        objective,
        allow_split,
        deadline_seconds: None,
        max_total_cost_microusd: None,
        max_jobs: None,
        min_distinct_targets: 1,
        max_distinct_targets: None,
    }
}

fn value(
    name: &str,
    request: &AllocationRequest,
    backends: &[AllocationBackend],
) -> serde_json::Value {
    match solve_allocation(request, backends) {
        Ok(solution) => serde_json::json!({
            "name": name,
            "ok": true,
            "solution": solution,
        }),
        Err(error) => serde_json::json!({
            "name": name,
            "ok": false,
            "error": {
                "kind": format!("{:?}", error.kind),
                "code": error.code,
                "message": error.message,
                "details": error.details,
            },
        }),
    }
}

fn main() {
    let mut scenarios = Vec::new();

    let activation_backends = vec![
        backend("a", 0, 1, 1, 10_000, 10, 1, 0.0001),
        backend("b", 0, 2, 1, 10_000, 10, 1, 0.0001),
    ];
    scenarios.push(value(
        "activation_single_better",
        &request(AllocationObjective::MinCost, 1_000, true),
        &activation_backends,
    ));

    let deadline_backends = vec![
        backend("slow-a", 0, 1, 100, 10_000, 1, 100, 0.001),
        backend("slow-b", 0, 1, 100, 10_000, 1, 100, 0.001),
    ];
    let mut deadline = request(AllocationObjective::MinMakespan, 10_000, true);
    deadline.deadline_seconds = Some(6.0);
    scenarios.push(value("tight_deadline_split", &deadline, &deadline_backends));

    let capacity_backends = vec![
        backend("a", 0, 1, 1_000, 5_000, 1, 100, 0.001),
        backend("b", 0, 1, 1_000, 5_000, 1, 100, 0.001),
    ];
    let mut capacity = request(AllocationObjective::MinMakespan, 9_000, true);
    capacity.deadline_seconds = Some(6.0);
    scenarios.push(value("capacity_granularity", &capacity, &capacity_backends));
    let mut impossible = capacity.clone();
    impossible.total_shots = 9_050;
    scenarios.push(value(
        "rounding_infeasible",
        &impossible,
        &capacity_backends,
    ));

    let mut stale = vec![backend("stale", 100, 3, 1, 1_000, 1, 1, 0.001)];
    stale[0].price_fresh = false;
    scenarios.push(value(
        "stale_unknown_cost",
        &request(AllocationObjective::MinMakespan, 100, false),
        &stale,
    ));

    let fixture_backends = vec![
        backend("a", 1_000, 1, 1_000, 50_000, 10, 1_000, 0.00001),
        backend("b", 0, 3, 1_000, 50_000, 10, 1_000, 0.00002),
        backend("c", 500, 2, 1_000, 50_000, 10, 1_000, 0.00003),
    ];
    scenarios.push(value(
        "hundred_thousand_makespan",
        &request(AllocationObjective::MinMakespan, 100_000, true),
        &fixture_backends,
    ));

    let statistical = AllocationObjective::MinStatistical {
        target_weights: BTreeMap::from([("a".to_string(), 0.5), ("b".to_string(), 0.5)]),
    };
    scenarios.push(value(
        "noise_aware_objective",
        &request(statistical, 10_000, true),
        &fixture_backends[..2],
    ));

    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "schema": "hr20-allocation-evidence/1",
            "scenarios": scenarios,
        }))
        .unwrap()
    );
}
