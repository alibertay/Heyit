//! HR306 focused optimizer checks.
//!
//! The oracle below is an independent exhaustive enumerator over small integer
//! allocations. It deliberately re-implements feasibility and objective
//! evaluation instead of calling the production solver.

use std::collections::BTreeSet;

use qrt_engine::allocation::{
    solve_allocation, AllocationBackend, AllocationObjective, AllocationRequest, AllocationWeights,
};

#[allow(clippy::too_many_arguments)]
fn backend(
    id: &str,
    resource: &str,
    activation: u64,
    per_shot: u64,
    granularity: u64,
    max_shots_per_job: u64,
    max_jobs: u32,
    seconds_per_shot: f64,
    quality: Option<f64>,
) -> AllocationBackend {
    AllocationBackend {
        id: id.to_string(),
        resource_key: resource.to_string(),
        available: true,
        activation_microusd: activation,
        per_shot_microusd: per_shot,
        minimum_microusd: 0,
        shot_granularity: granularity,
        min_shots: 1,
        max_shots_per_job,
        max_jobs,
        concurrent_slots: max_jobs,
        queue_seconds: 0.0,
        seconds_per_shot,
        bias_abs: Some(0.0),
        uncertainty_per_shot: Some(1.0),
        statistical_source: "synthetic declared test evidence".to_string(),
        price_fresh: true,
        time_known: true,
        quality_error: quality,
        quality_confidence: Some(0.95),
        quality_provenance: "synthetic declared test quality".to_string(),
        evidence_class: "synthetic_test_fixture".to_string(),
    }
}

fn request(
    objective: AllocationObjective,
    total: u64,
    min: usize,
    max: Option<usize>,
) -> AllocationRequest {
    AllocationRequest {
        total_shots: total,
        objective,
        allow_split: true,
        deadline_seconds: None,
        max_total_cost_microusd: None,
        max_jobs: None,
        min_distinct_targets: min,
        max_distinct_targets: max,
    }
}

struct Quote {
    cost: u64,
    seconds: f64,
}

fn quote(backend: &AllocationBackend, shots: u64) -> Option<Quote> {
    if shots == 0 || shots % backend.shot_granularity != 0 {
        return None;
    }
    let jobs = shots.div_ceil(backend.max_shots_per_job).max(1);
    if jobs > backend.max_jobs as u64 {
        return None;
    }
    let billable = shots.div_ceil(backend.shot_granularity) * backend.shot_granularity;
    let cost = backend
        .activation_microusd
        .checked_mul(jobs)?
        .checked_add(backend.per_shot_microusd.checked_mul(billable)?)?;
    let wave = jobs.div_ceil(backend.concurrent_slots as u64);
    let seconds =
        backend.queue_seconds + backend.seconds_per_shot * shots as f64 * wave as f64 / jobs as f64;
    Some(Quote { cost, seconds })
}

fn normalize(value: f64, min: f64, max: f64) -> f64 {
    if max > min {
        ((value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Clone)]
struct OracleCandidate {
    value: f64,
}

fn oracle(request: &AllocationRequest, backends: &[AllocationBackend]) -> Option<OracleCandidate> {
    let mut cost_min = f64::INFINITY;
    let mut cost_max = f64::NEG_INFINITY;
    let mut time_min = f64::INFINITY;
    let mut time_max = f64::NEG_INFINITY;
    let mut quality_min = f64::INFINITY;
    let mut quality_max = f64::NEG_INFINITY;
    for backend in backends {
        if let Some(q) = quote(backend, request.total_shots) {
            cost_min = cost_min.min(q.cost as f64);
            cost_max = cost_max.max(q.cost as f64);
            time_min = time_min.min(q.seconds);
            time_max = time_max.max(q.seconds);
        }
        if let Some(quality) = backend.quality_error {
            quality_min = quality_min.min(quality);
            quality_max = quality_max.max(quality);
        }
    }
    let weights = match &request.objective {
        AllocationObjective::Custom { weights } => weights.normalized().ok()?,
        _ => AllocationWeights::default(),
    };
    let objective_value = |cost: u64, makespan: f64, quality: Option<f64>| -> Option<f64> {
        let value = match &request.objective {
            AllocationObjective::MinCost => cost as f64,
            AllocationObjective::MinMakespan | AllocationObjective::MaxPerformance => makespan,
            AllocationObjective::MaxAccuracy => quality?,
            AllocationObjective::Balanced | AllocationObjective::Custom { .. } => {
                let cost_component = normalize(cost as f64, cost_min, cost_max);
                let time_component = normalize(makespan, time_min, time_max);
                let quality_component = match quality {
                    Some(value) => normalize(value, quality_min, quality_max),
                    None => 1.0,
                };
                weights.cost * cost_component
                    + weights.time * time_component
                    + weights.quality * quality_component
            }
            AllocationObjective::MinStatistical { .. }
            | AllocationObjective::MinVariance { .. } => return None,
        };
        value.is_finite().then_some(value)
    };
    let mut best: Option<f64> = None;
    fn recurse(
        index: usize,
        remaining: u64,
        backends: &[AllocationBackend],
        request: &AllocationRequest,
        shots: &mut Vec<u64>,
        best: &mut Option<f64>,
        objective_value: &impl Fn(u64, f64, Option<f64>) -> Option<f64>,
    ) {
        if index == backends.len() {
            if remaining != 0 {
                return;
            }
            let mut resources = BTreeSet::new();
            let mut cost = 0u64;
            let mut makespan = 0.0f64;
            let mut quality_known = true;
            let mut quality = 0.0f64;
            for (backend, allocation) in backends.iter().zip(shots.iter()) {
                if *allocation == 0 {
                    continue;
                }
                let Some(q) = quote(backend, *allocation) else {
                    return;
                };
                cost = match cost.checked_add(q.cost) {
                    Some(value) => value,
                    None => return,
                };
                makespan = makespan.max(q.seconds);
                resources.insert(backend.resource_key.clone());
                match backend.quality_error {
                    Some(error) => quality = quality.max(error),
                    None => quality_known = false,
                }
            }
            if resources.len() < request.min_distinct_targets {
                return;
            }
            if let Some(max) = request.max_distinct_targets {
                if resources.len() > max {
                    return;
                }
            }
            let quality = if quality_known { Some(quality) } else { None };
            if matches!(request.objective, AllocationObjective::MaxAccuracy) && quality.is_none() {
                return;
            }
            if let Some(value) = objective_value(cost, makespan, quality) {
                if best.map(|current| value < current - 1e-12).unwrap_or(true) {
                    *best = Some(value);
                }
            }
            return;
        }
        let backend = &backends[index];
        let step = backend.shot_granularity.max(1);
        let max_units = remaining / step;
        let mut units = 0u64;
        loop {
            let allocation = units * step;
            if units > 0 && allocation > backend.max_shots_per_job * backend.max_jobs as u64 {
                break;
            }
            shots[index] = allocation;
            recurse(
                index + 1,
                remaining - allocation,
                backends,
                request,
                shots,
                best,
                objective_value,
            );
            if units >= max_units {
                break;
            }
            units += 1;
        }
        shots[index] = 0;
    }
    let mut shots = vec![0u64; backends.len()];
    recurse(
        0,
        request.total_shots,
        backends,
        request,
        &mut shots,
        &mut best,
        &objective_value,
    );
    best.map(|value| OracleCandidate { value })
}

fn seeded_backends(seed: u64) -> Vec<AllocationBackend> {
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 33
    };
    let count = 2 + (next() % 2) as usize;
    let mut backends = Vec::new();
    for index in 0..count {
        let granularity = [1u64, 2, 5, 10][(next() % 4) as usize];
        let activation = [0u64, 5, 25, 100][(next() % 4) as usize];
        let per_shot = 1 + next() % 5;
        let quality = if next() % 4 == 0 {
            None
        } else {
            Some((next() % 1000) as f64 / 100_000.0)
        };
        backends.push(backend(
            &format!("b{index}"),
            &format!("resource-{index}"),
            activation,
            per_shot,
            granularity,
            10_000,
            4,
            0.0001 * (1 + next() % 7) as f64,
            quality,
        ));
    }
    backends
}

#[test]
fn three_hundred_small_random_cases_match_independent_oracle() {
    let mut examined = 0usize;
    let mut feasible = 0usize;
    for seed in 0..300u64 {
        let backends = seeded_backends(seed);
        let total = 20 + seed % 41;
        let min = 1 + (seed as usize % 2);
        let max = Some(backends.len().min(3));
        let objective = match seed % 5 {
            0 => AllocationObjective::MinCost,
            1 => AllocationObjective::MaxPerformance,
            2 => AllocationObjective::MaxAccuracy,
            3 => AllocationObjective::Balanced,
            _ => AllocationObjective::Custom {
                weights: AllocationWeights::new(0.5, 0.3, 0.2).unwrap(),
            },
        };
        let request = request(objective, total, min, max);
        let expected = oracle(&request, &backends);
        match solve_allocation(&request, &backends) {
            Ok(solution) => {
                let expected = expected.expect("oracle must find a feasible solution");
                assert_eq!(solution.total_shots, total, "seed {seed}");
                assert_eq!(
                    solution
                        .allocations
                        .iter()
                        .map(|slice| slice.shots)
                        .sum::<u64>(),
                    total,
                    "seed {seed}"
                );
                assert!(solution.distinct_targets >= min, "seed {seed}");
                assert!(
                    (solution.objective_value - expected.value).abs() < 1e-9,
                    "seed {seed}: solver {} oracle {}",
                    solution.objective_value,
                    expected.value
                );
                feasible += 1;
            }
            Err(error) => {
                assert!(
                    expected.is_none(),
                    "seed {seed}: solver failed but oracle found a plan: {error:?}"
                );
            }
        }
        examined += 1;
    }
    assert_eq!(examined, 300);
    assert!(feasible >= 200, "only {feasible} feasible oracle cases");
}

#[test]
fn objective_conflicts_select_different_allocations() {
    let backends = vec![
        backend("cheap-slow", "r-a", 0, 1, 10, 100_000, 1, 0.01, Some(0.10)),
        backend(
            "fast-costly",
            "r-b",
            100,
            6,
            10,
            100_000,
            1,
            0.0001,
            Some(0.05),
        ),
        backend(
            "accurate",
            "r-c",
            50,
            3,
            10,
            100_000,
            1,
            0.0005,
            Some(0.001),
        ),
    ];
    let min_cost = solve_allocation(
        &request(AllocationObjective::MinCost, 10_000, 1, Some(3)),
        &backends,
    )
    .unwrap();
    let performance = solve_allocation(
        &request(AllocationObjective::MaxPerformance, 10_000, 1, Some(3)),
        &backends,
    )
    .unwrap();
    let accuracy = solve_allocation(
        &request(AllocationObjective::MaxAccuracy, 10_000, 1, Some(3)),
        &backends,
    )
    .unwrap();
    assert_ne!(min_cost.allocations, performance.allocations);
    assert_ne!(min_cost.allocations, accuracy.allocations);
    assert_eq!(min_cost.allocations.len(), 1);
    assert_eq!(min_cost.allocations[0].backend, "cheap-slow");
    // Parallel waves can make a split faster than any single target; the
    // performance objective must be allowed to use that real concurrency.
    assert!(performance.distinct_targets >= 2);
    assert!(performance.makespan_seconds < 1.0);
    assert_eq!(accuracy.allocations.len(), 1);
    assert_eq!(accuracy.allocations[0].backend, "accurate");
    let custom_cost_only = solve_allocation(
        &request(
            AllocationObjective::Custom {
                weights: AllocationWeights::new(1.0, 0.0, 0.0).unwrap(),
            },
            10_000,
            1,
            Some(3),
        ),
        &backends,
    )
    .unwrap();
    let custom_quality_only = solve_allocation(
        &request(
            AllocationObjective::Custom {
                weights: AllocationWeights::new(0.0, 0.0, 1.0).unwrap(),
            },
            10_000,
            1,
            Some(3),
        ),
        &backends,
    )
    .unwrap();
    assert_ne!(
        custom_cost_only.allocations,
        custom_quality_only.allocations
    );
}

#[test]
fn cardinality_counts_physical_resources_not_engine_aliases() {
    let aliases = vec![
        backend(
            "engine-a",
            "same-physical-pool",
            0,
            1,
            10,
            100_000,
            1,
            0.001,
            Some(0.01),
        ),
        backend(
            "engine-b",
            "same-physical-pool",
            0,
            2,
            10,
            100_000,
            1,
            0.002,
            Some(0.01),
        ),
    ];
    let error = solve_allocation(
        &request(AllocationObjective::MinCost, 1_000, 2, Some(2)),
        &aliases,
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("code").map(String::as_str),
        Some("ALL_INFEASIBLE")
    );
    let distinct = vec![
        backend(
            "engine-a",
            "pool-a",
            0,
            1,
            10,
            100_000,
            1,
            0.001,
            Some(0.01),
        ),
        backend(
            "engine-b",
            "pool-b",
            0,
            2,
            10,
            100_000,
            1,
            0.002,
            Some(0.01),
        ),
    ];
    let solution = solve_allocation(
        &request(AllocationObjective::MinCost, 1_000, 2, Some(2)),
        &distinct,
    )
    .unwrap();
    assert_eq!(solution.distinct_targets, 2);
    assert!(!solution.best_single.feasible);
}

#[test]
fn large_case_conserves_shots_and_discloses_heuristic() {
    let backends = vec![
        backend("a", "ra", 1_000, 1, 1_000, 50_000, 4, 0.00001, Some(0.01)),
        backend("b", "rb", 0, 3, 1_000, 50_000, 4, 0.00002, Some(0.02)),
        backend("c", "rc", 500, 2, 1_000, 50_000, 4, 0.00003, Some(0.03)),
    ];
    let request = request(AllocationObjective::Balanced, 100_000, 2, Some(3));
    let solution = solve_allocation(&request, &backends).unwrap();
    assert_eq!(solution.total_shots, 100_000);
    assert!(solution.distinct_targets >= 2);
    assert!(solution
        .allocations
        .iter()
        .all(|slice| slice.shots % 1_000 == 0));
    assert!(solution.optimality.nodes_explored > 0);
}
