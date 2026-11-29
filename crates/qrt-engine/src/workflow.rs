//! Typed hybrid workflow DAG with a narrow Rust host-task interface. There is no
//! arbitrary code evaluation, shell execution or remote callback surface.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use qrt_core::{Circuit, Limits, PauliSum, Result, RuntimeError};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NodeValue {
    Scalar { value: f64 },
    Parameters { values: Vec<f64> },
}

impl NodeValue {
    fn as_scalar(&self, node: usize) -> Result<f64> {
        match self {
            Self::Scalar { value } if value.is_finite() => Ok(*value),
            Self::Scalar { .. } => Err(RuntimeError::invalid("workflow scalar is not finite")),
            Self::Parameters { .. } => Err(RuntimeError::invalid(format!(
                "workflow node {node} expected a scalar but received parameters"
            ))),
        }
    }

    fn as_parameters(&self, node: usize) -> Result<&[f64]> {
        match self {
            Self::Parameters { values } if values.iter().all(|v| v.is_finite()) => Ok(values),
            Self::Parameters { .. } => Err(RuntimeError::invalid(
                "workflow parameter vector is not finite",
            )),
            Self::Scalar { .. } => Err(RuntimeError::invalid(format!(
                "workflow node {node} expected parameters but received a scalar"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassicalTask {
    /// New parameters = current - learning_rate * (E_plus - E_minus) / 2.
    /// Dependencies must be [scalar E_plus, scalar E_minus, Parameters current].
    VqeGradientStep { learning_rate: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowNodeKind {
    Input {
        value: NodeValue,
    },
    QuantumExpectation {
        circuit: Circuit,
        observable: PauliSum,
        #[serde(default)]
        parameter_bindings: BTreeMap<String, usize>,
    },
    Classical(ClassicalTask),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowNode {
    pub id: usize,
    pub depends_on: Vec<usize>,
    pub kind: WorkflowNodeKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub nodes: Vec<WorkflowNode>,
}

impl Workflow {
    pub fn new(nodes: Vec<WorkflowNode>) -> Self {
        Self { nodes }
    }

    /// Validate unique ids, dependency existence, acyclicity and value types.
    pub fn validate(&self, limits: &Limits) -> Result<()> {
        if self.nodes.is_empty() {
            return Err(RuntimeError::invalid(
                "workflow must contain at least one node",
            ));
        }
        if self.nodes.len() > 4096 {
            return Err(RuntimeError::budget("workflow has too many nodes"));
        }
        let mut ids = BTreeSet::new();
        for node in &self.nodes {
            if !ids.insert(node.id) {
                return Err(RuntimeError::invalid(format!(
                    "duplicate workflow node id {}",
                    node.id
                )));
            }
        }
        for node in &self.nodes {
            let mut deps = BTreeSet::new();
            for dep in &node.depends_on {
                if !ids.contains(dep) {
                    return Err(RuntimeError::invalid(format!(
                        "node {} depends on missing node {dep}",
                        node.id
                    )));
                }
                if !deps.insert(dep) {
                    return Err(RuntimeError::invalid("duplicate dependency"));
                }
            }
            match &node.kind {
                WorkflowNodeKind::Input { .. } => {
                    if !node.depends_on.is_empty() {
                        return Err(RuntimeError::invalid(
                            "input node must not have dependencies",
                        ));
                    }
                }
                WorkflowNodeKind::QuantumExpectation {
                    circuit,
                    observable,
                    parameter_bindings,
                } => {
                    circuit.validate(limits)?;
                    if observable.num_qubits != circuit.qubits {
                        return Err(RuntimeError::invalid(
                            "workflow observable width does not match its circuit",
                        ));
                    }
                    for instruction in &circuit.instructions {
                        match instruction.op {
                            qrt_core::Op::Gate { .. } | qrt_core::Op::Barrier { .. } => {}
                            _ => {
                                return Err(RuntimeError::invalid(
                                    "workflow quantum expectations require unitary preparation circuits",
                                ))
                            }
                        }
                    }
                    if !parameter_bindings.is_empty() {
                        if node.depends_on.len() != 1 {
                            return Err(RuntimeError::invalid(
                                "parameterized quantum node requires exactly one parameter dependency",
                            ));
                        }
                        for name in parameter_bindings.keys() {
                            if !circuit.parameters.contains_key(name) {
                                return Err(RuntimeError::invalid(format!(
                                    "binding references undeclared parameter '{name}'"
                                )));
                            }
                        }
                    }
                }
                WorkflowNodeKind::Classical(ClassicalTask::VqeGradientStep { learning_rate }) => {
                    if !learning_rate.is_finite() || *learning_rate <= 0.0 {
                        return Err(RuntimeError::invalid(
                            "VQE learning rate must be finite and positive",
                        ));
                    }
                    if node.depends_on.len() != 3 {
                        return Err(RuntimeError::invalid(
                            "VqeGradientStep requires three dependencies",
                        ));
                    }
                }
            }
        }
        self.topological_order()?;
        Ok(())
    }

    pub fn topological_order(&self) -> Result<Vec<usize>> {
        let mut indegree: BTreeMap<usize, usize> = BTreeMap::new();
        let mut children: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for node in &self.nodes {
            indegree.entry(node.id).or_insert(0);
            for dep in &node.depends_on {
                if !indegree.contains_key(dep) {
                    return Err(RuntimeError::invalid(
                        "dependency graph references a missing node",
                    ));
                }
                match indegree.get_mut(&node.id) {
                    Some(entry) => *entry += 1,
                    None => {
                        return Err(RuntimeError::internal(
                            "workflow indegree bookkeeping is inconsistent",
                        ))
                    }
                }
                children.entry(*dep).or_default().push(node.id);
            }
        }
        let mut ready: Vec<usize> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(id, _)| *id)
            .collect();
        ready.sort_unstable();
        let mut order = Vec::with_capacity(self.nodes.len());
        while !ready.is_empty() {
            let id = ready.remove(0);
            order.push(id);
            if let Some(next) = children.get(&id) {
                for child in next {
                    let degree = indegree
                        .get_mut(child)
                        .ok_or_else(|| RuntimeError::internal("workflow indegree missing"))?;
                    *degree -= 1;
                    if *degree == 0 {
                        ready.push(*child);
                    }
                }
                ready.sort_unstable();
            }
        }
        if order.len() != self.nodes.len() {
            return Err(RuntimeError::invalid("workflow graph contains a cycle"));
        }
        Ok(order)
    }

    fn node(&self, id: usize) -> Result<&WorkflowNode> {
        self.nodes
            .iter()
            .find(|n| n.id == id)
            .ok_or_else(|| RuntimeError::internal("workflow node disappeared"))
    }

    /// Execute the DAG. Quantum expectation nodes call the typed host callback;
    /// no other side effects or external calls occur.
    pub fn execute<F>(&self, limits: &Limits, quantum: &mut F) -> Result<BTreeMap<usize, NodeValue>>
    where
        F: FnMut(&Circuit, &PauliSum) -> Result<f64>,
    {
        self.validate(limits)?;
        let order = self.topological_order()?;
        let mut values: BTreeMap<usize, NodeValue> = BTreeMap::new();
        for id in order {
            let node = self.node(id)?;
            let value = match &node.kind {
                WorkflowNodeKind::Input { value } => value.clone(),
                WorkflowNodeKind::QuantumExpectation {
                    circuit,
                    observable,
                    parameter_bindings,
                } => {
                    let bound = if parameter_bindings.is_empty() {
                        circuit.clone()
                    } else {
                        let dep = node.depends_on[0];
                        let params = values
                            .get(&dep)
                            .ok_or_else(|| {
                                RuntimeError::internal("dependency value is not available")
                            })?
                            .as_parameters(dep)?;
                        let mut bindings = BTreeMap::new();
                        for (name, index) in parameter_bindings {
                            let value = params.get(*index).ok_or_else(|| {
                                RuntimeError::invalid(format!(
                                    "parameter binding index {index} is out of range"
                                ))
                            })?;
                            bindings.insert(name.clone(), *value);
                        }
                        circuit.bind(&bindings)?
                    };
                    bound.validate(limits)?;
                    let value = quantum(&bound, observable)?;
                    if !value.is_finite() {
                        return Err(RuntimeError::internal(
                            "quantum callback returned a non-finite expectation",
                        ));
                    }
                    NodeValue::Scalar { value }
                }
                WorkflowNodeKind::Classical(ClassicalTask::VqeGradientStep { learning_rate }) => {
                    let plus = values
                        .get(&node.depends_on[0])
                        .ok_or_else(|| RuntimeError::internal("missing E_plus dependency"))?
                        .as_scalar(node.depends_on[0])?;
                    let minus = values
                        .get(&node.depends_on[1])
                        .ok_or_else(|| RuntimeError::internal("missing E_minus dependency"))?
                        .as_scalar(node.depends_on[1])?;
                    let current = values
                        .get(&node.depends_on[2])
                        .ok_or_else(|| RuntimeError::internal("missing parameter dependency"))?
                        .as_parameters(node.depends_on[2])?
                        .to_vec();
                    let gradient = (plus - minus) / 2.0;
                    let updated = current
                        .iter()
                        .map(|value| value - learning_rate * gradient)
                        .collect::<Vec<_>>();
                    if updated.iter().any(|v| !v.is_finite()) {
                        return Err(RuntimeError::internal(
                            "workflow parameter update produced a non-finite value",
                        ));
                    }
                    NodeValue::Parameters { values: updated }
                }
            };
            values.insert(id, value);
        }
        Ok(values)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VqeIteration {
    pub iteration: usize,
    pub theta: f64,
    pub expectation: f64,
    pub gradient: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VqeReport {
    pub final_theta: f64,
    pub final_expectation: f64,
    pub exact_reference_at_final: f64,
    pub exact_minimum: f64,
    pub iterations: Vec<VqeIteration>,
}

/// Deterministic one-parameter VQE example for H = 0.5 Z + 0.5 X with the
/// Ry(theta) ansatz. The quantum callback is supplied by the caller (local
/// simulator, estimator runner or a future authorized provider adapter).
pub fn run_vqe_example<F>(
    initial_theta: f64,
    learning_rate: f64,
    iterations: usize,
    limits: &Limits,
    mut quantum: F,
) -> Result<VqeReport>
where
    F: FnMut(&Circuit, &PauliSum) -> Result<f64>,
{
    if !initial_theta.is_finite() {
        return Err(RuntimeError::invalid("initial theta must be finite"));
    }
    if !learning_rate.is_finite() || learning_rate <= 0.0 {
        return Err(RuntimeError::invalid(
            "learning rate must be finite and positive",
        ));
    }
    if iterations == 0 || iterations > 10_000 {
        return Err(RuntimeError::invalid(
            "iteration count is outside a safe range",
        ));
    }
    let observable = PauliSum::parse("0.5*Z+0.5*X", 1, None)?;
    let mut theta = initial_theta;
    let mut logs = Vec::with_capacity(iterations + 1);
    for iteration in 0..=iterations {
        let exp = expectation_at(theta, &observable, limits, &mut quantum)?;
        if iteration == 0 {
            logs.push(VqeIteration {
                iteration,
                theta,
                expectation: exp,
                gradient: f64::NAN,
            });
        }
        if iteration == iterations {
            break;
        }
        let mut nodes = Vec::new();
        nodes.push(WorkflowNode {
            id: 0,
            depends_on: vec![],
            kind: WorkflowNodeKind::Input {
                value: NodeValue::Parameters {
                    values: vec![theta],
                },
            },
        });
        for (modified_id, shifted) in [
            (1usize, theta + std::f64::consts::FRAC_PI_2),
            (2usize, theta - std::f64::consts::FRAC_PI_2),
        ] {
            nodes.push(WorkflowNode {
                id: modified_id,
                depends_on: vec![],
                kind: WorkflowNodeKind::Input {
                    value: NodeValue::Parameters {
                        values: vec![shifted],
                    },
                },
            });
        }
        for (quantum_id, parameter_id) in [(3usize, 1usize), (4usize, 2usize)] {
            let mut circuit = Circuit::new(1, 0);
            circuit.declare_parameter("theta")?;
            circuit.add_rotation(qrt_core::Gate::Ry, 0, qrt_core::Expr::param("theta")?)?;
            let mut bindings = BTreeMap::new();
            bindings.insert("theta".to_string(), 0usize);
            nodes.push(WorkflowNode {
                id: quantum_id,
                depends_on: vec![parameter_id],
                kind: WorkflowNodeKind::QuantumExpectation {
                    circuit,
                    observable: observable.clone(),
                    parameter_bindings: bindings,
                },
            });
        }
        nodes.push(WorkflowNode {
            id: 5,
            depends_on: vec![3, 4, 0],
            kind: WorkflowNodeKind::Classical(ClassicalTask::VqeGradientStep { learning_rate }),
        });
        let workflow = Workflow::new(nodes);
        let values = workflow.execute(limits, &mut quantum)?;
        let new_theta = values
            .get(&5)
            .ok_or_else(|| RuntimeError::internal("workflow missing parameter output"))?
            .as_parameters(5)?[0];
        let gradient = (theta - new_theta) / learning_rate;
        theta = new_theta;
        let exp = expectation_at(theta, &observable, limits, &mut quantum)?;
        logs.push(VqeIteration {
            iteration: iteration + 1,
            theta,
            expectation: exp,
            gradient,
        });
    }
    let final_expectation = logs
        .last()
        .map(|l| l.expectation)
        .ok_or_else(|| RuntimeError::internal("empty VQE log"))?;
    let exact_minimum = -(0.5f64 * 0.5 + 0.5 * 0.5).sqrt();
    Ok(VqeReport {
        final_theta: theta,
        final_expectation,
        exact_reference_at_final: 0.5 * theta.cos() + 0.5 * theta.sin(),
        exact_minimum,
        iterations: logs,
    })
}

fn expectation_at<F>(
    theta: f64,
    observable: &PauliSum,
    limits: &Limits,
    quantum: &mut F,
) -> Result<f64>
where
    F: FnMut(&Circuit, &PauliSum) -> Result<f64>,
{
    let mut circuit = Circuit::new(1, 0);
    circuit.add_rotation(qrt_core::Gate::Ry, 0, qrt_core::Expr::constant(theta)?)?;
    circuit.validate(limits)?;
    let value = quantum(&circuit, observable)?;
    if !value.is_finite() {
        return Err(RuntimeError::internal(
            "quantum callback returned a non-finite value",
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qrt_core::{CancelToken, Gate};
    use qrt_sim::{exact_expectation, KernelMode};

    fn exact_quantum(limits: &Limits) -> impl FnMut(&Circuit, &PauliSum) -> Result<f64> + '_ {
        move |circuit, observable| {
            exact_expectation(
                circuit,
                observable,
                KernelMode::Reference,
                limits,
                &CancelToken::new(),
            )
        }
    }

    #[test]
    fn cycle_and_missing_dependency_are_rejected() {
        let limits = Limits::default();
        let cyclic = Workflow::new(vec![
            WorkflowNode {
                id: 0,
                depends_on: vec![1],
                kind: WorkflowNodeKind::Input {
                    value: NodeValue::Scalar { value: 0.0 },
                },
            },
            WorkflowNode {
                id: 1,
                depends_on: vec![0],
                kind: WorkflowNodeKind::Input {
                    value: NodeValue::Scalar { value: 0.0 },
                },
            },
        ]);
        assert!(cyclic.validate(&limits).is_err());
        let missing = Workflow::new(vec![WorkflowNode {
            id: 0,
            depends_on: vec![9],
            kind: WorkflowNodeKind::Input {
                value: NodeValue::Scalar { value: 0.0 },
            },
        }]);
        assert!(missing.validate(&limits).is_err());
    }

    #[test]
    fn quantum_binding_feeds_parameterized_circuit() {
        let limits = Limits::default();
        let mut circuit = Circuit::new(1, 0);
        circuit.declare_parameter("theta").unwrap();
        circuit
            .add_rotation(Gate::Ry, 0, qrt_core::Expr::param("theta").unwrap())
            .unwrap();
        let workflow = Workflow::new(vec![
            WorkflowNode {
                id: 0,
                depends_on: vec![],
                kind: WorkflowNodeKind::Input {
                    value: NodeValue::Parameters {
                        values: vec![std::f64::consts::FRAC_PI_2],
                    },
                },
            },
            WorkflowNode {
                id: 1,
                depends_on: vec![0],
                kind: WorkflowNodeKind::QuantumExpectation {
                    circuit,
                    observable: PauliSum::parse("Z", 1, None).unwrap(),
                    parameter_bindings: [("theta".to_string(), 0usize)].into_iter().collect(),
                },
            },
        ]);
        let mut q = exact_quantum(&limits);
        let values = workflow.execute(&limits, &mut q).unwrap();
        match &values[&1] {
            NodeValue::Scalar { value } => assert!(value.abs() < 1e-12),
            _ => panic!("expected scalar"),
        }
    }

    #[test]
    fn vqe_example_converges_and_logs_against_exact_reference() {
        let limits = Limits::default();
        let mut quantum = exact_quantum(&limits);
        let report = run_vqe_example(0.0, 0.2, 25, &limits, &mut quantum).unwrap();
        assert_eq!(report.iterations.len(), 26);
        assert!((report.exact_reference_at_final - report.final_expectation).abs() < 1e-10);
        assert!(
            report.final_expectation < report.iterations[0].expectation - 0.4,
            "VQE did not improve: {:?} -> {}",
            report.iterations[0].expectation,
            report.final_expectation
        );
        assert!((report.final_expectation - report.exact_minimum).abs() < 0.2);
        assert!(report
            .iterations
            .iter()
            .skip(1)
            .all(|l| l.gradient.is_finite()));
    }

    #[test]
    fn host_task_requires_typed_inputs() {
        let limits = Limits::default();
        let workflow = Workflow::new(vec![
            WorkflowNode {
                id: 0,
                depends_on: vec![],
                kind: WorkflowNodeKind::Input {
                    value: NodeValue::Scalar { value: 1.0 },
                },
            },
            WorkflowNode {
                id: 1,
                depends_on: vec![],
                kind: WorkflowNodeKind::Input {
                    value: NodeValue::Parameters { values: vec![] },
                },
            },
            WorkflowNode {
                id: 2,
                depends_on: vec![],
                kind: WorkflowNodeKind::Input {
                    value: NodeValue::Scalar { value: 2.0 },
                },
            },
            WorkflowNode {
                id: 3,
                depends_on: vec![0, 1, 2],
                kind: WorkflowNodeKind::Classical(ClassicalTask::VqeGradientStep {
                    learning_rate: 0.1,
                }),
            },
        ]);
        // Node 1 is a parameter vector, not a scalar, so the scalar expectation
        // slot type check must fail during execution.
        let mut q = exact_quantum(&limits);
        assert!(workflow.execute(&limits, &mut q).is_err());
    }
}
