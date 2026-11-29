//! PyO3 SDK. Native execution releases the GIL; all quantum semantics stay in
//! the shared Rust core. Typed errors are mapped to Python exception classes.

use std::collections::BTreeMap;

use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

use qrt_core::{Circuit, ErrorKind, Expectation, Limits, PauliSum, RuntimeError, IR_VERSION};
use qrt_engine::request::{
    BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy, ExecutionPolicy,
    ExecutionRequest as EngineRequest, PlanObjective,
};
use qrt_engine::QrtRuntime;

create_exception!(_qrt, QrtError, PyException);
create_exception!(_qrt, QrtInvalidInput, QrtError);
create_exception!(_qrt, QrtUnsupported, QrtError);
create_exception!(_qrt, QrtBudget, QrtError);
create_exception!(_qrt, QrtTimeout, QrtError);
create_exception!(_qrt, QrtCancelled, QrtError);
create_exception!(_qrt, QrtUnknownSubmission, QrtError);
create_exception!(_qrt, QrtBackendUnavailable, QrtError);
create_exception!(_qrt, QrtStorage, QrtError);
create_exception!(_qrt, QrtSecurity, QrtError);
create_exception!(_qrt, QrtInternal, QrtError);

fn to_py_err(error: RuntimeError) -> PyErr {
    let message = error.to_string();
    match error.kind {
        ErrorKind::InvalidInput => QrtInvalidInput::new_err(message),
        ErrorKind::Unsupported => QrtUnsupported::new_err(message),
        ErrorKind::Budget => QrtBudget::new_err(message),
        ErrorKind::Timeout => QrtTimeout::new_err(message),
        ErrorKind::Cancelled => QrtCancelled::new_err(message),
        ErrorKind::UnknownSubmission => QrtUnknownSubmission::new_err(message),
        ErrorKind::BackendUnavailable => QrtBackendUnavailable::new_err(message),
        ErrorKind::Storage | ErrorKind::Io => QrtStorage::new_err(message),
        ErrorKind::Security => QrtSecurity::new_err(message),
        ErrorKind::Internal => QrtInternal::new_err(message),
    }
}

fn parse_mode(value: &str) -> PyResult<ExecutionModePolicy> {
    match value {
        "simulation" => Ok(ExecutionModePolicy::Simulation),
        "hardware" => Ok(ExecutionModePolicy::Hardware),
        "either" => Ok(ExecutionModePolicy::Either),
        other => Err(QrtInvalidInput::new_err(format!(
            "unknown mode '{other}'; expected simulation, hardware or either"
        ))),
    }
}

fn parse_micros(value: &str) -> PyResult<u64> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') {
        return Err(QrtInvalidInput::new_err(
            "max_provider_cost_usd must be a nonnegative decimal string",
        ));
    }
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (value, ""),
    };
    if fraction.len() > 6 {
        return Err(QrtInvalidInput::new_err(
            "max_provider_cost_usd supports at most 6 fractional digits",
        ));
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole
            .parse()
            .map_err(|_| QrtInvalidInput::new_err("invalid USD decimal string"))?
    };
    let fraction: u64 = if fraction.is_empty() {
        0
    } else {
        format!("{fraction:0<6}")
            .parse()
            .map_err(|_| QrtInvalidInput::new_err("invalid USD fraction"))?
    };
    whole
        .checked_mul(1_000_000)
        .and_then(|v| v.checked_add(fraction))
        .ok_or_else(|| QrtBudget::new_err("USD cap overflows micro-USD"))
}

#[pyclass(name = "Circuit")]
#[derive(Clone)]
pub struct PyCircuit {
    inner: Circuit,
}

#[pymethods]
impl PyCircuit {
    #[new]
    #[pyo3(signature = (qubits, clbits=None))]
    fn new(qubits: usize, clbits: Option<usize>) -> PyResult<Self> {
        let clbits = clbits.unwrap_or(qubits);
        let circuit = Circuit::new(qubits, clbits);
        circuit.validate(&Limits::default()).map_err(to_py_err)?;
        Ok(Self { inner: circuit })
    }

    #[staticmethod]
    fn from_qasm(source: &str) -> PyResult<Self> {
        let circuit = qrt_core::qasm::parse_qasm_with_limits(source, &Limits::default())
            .map_err(to_py_err)?;
        Ok(Self { inner: circuit })
    }

    fn to_qasm(&self) -> PyResult<String> {
        qrt_core::qasm::export_qasm(&self.inner).map_err(to_py_err)
    }

    fn hash(&self) -> String {
        qrt_core::hash_circuit(&self.inner)
    }

    #[getter]
    fn num_qubits(&self) -> usize {
        self.inner.qubits
    }

    #[getter]
    fn num_clbits(&self) -> usize {
        self.inner.clbits
    }

    #[getter]
    fn parameters(&self) -> Vec<String> {
        self.inner.parameters.keys().cloned().collect()
    }

    fn bind(&self, parameters: &Bound<'_, PyDict>) -> PyResult<Self> {
        let mut values = BTreeMap::new();
        for (key, value) in parameters.iter() {
            let name: String = key.extract()?;
            let val: f64 = value.extract()?;
            if !val.is_finite() {
                return Err(QrtInvalidInput::new_err("parameter values must be finite"));
            }
            values.insert(name, val);
        }
        let bound = self.inner.bind(&values).map_err(to_py_err)?;
        Ok(Self { inner: bound })
    }

    fn h(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::H, target)
    }
    fn x(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::X, target)
    }
    fn y(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::Y, target)
    }
    fn z(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::Z, target)
    }
    fn s(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::S, target)
    }
    fn sdg(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::Sdg, target)
    }
    fn t(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::T, target)
    }
    fn tdg(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::Tdg, target)
    }
    fn id(&self, target: usize) -> PyResult<Self> {
        self.gate(qrt_core::Gate::Id, target)
    }
    fn rx(&self, target: usize, angle: f64) -> PyResult<Self> {
        self.rotation(qrt_core::Gate::Rx, target, angle)
    }
    fn ry(&self, target: usize, angle: f64) -> PyResult<Self> {
        self.rotation(qrt_core::Gate::Ry, target, angle)
    }
    fn rz(&self, target: usize, angle: f64) -> PyResult<Self> {
        self.rotation(qrt_core::Gate::Rz, target, angle)
    }
    fn cx(&self, control: usize, target: usize) -> PyResult<Self> {
        self.two_qubit(qrt_core::Gate::Cx, control, target)
    }
    fn cz(&self, control: usize, target: usize) -> PyResult<Self> {
        self.two_qubit(qrt_core::Gate::Cz, control, target)
    }
    fn swap(&self, first: usize, second: usize) -> PyResult<Self> {
        self.two_qubit(qrt_core::Gate::Swap, first, second)
    }
    fn cp(&self, control: usize, target: usize, angle: f64) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner
            .add_gate_expr(
                qrt_core::Gate::Cp,
                &[control, target],
                vec![qrt_core::Expr::constant(angle).map_err(to_py_err)?],
            )
            .map_err(to_py_err)?;
        Ok(Self { inner })
    }
    fn measure(&self, qubit: usize, clbit: usize) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner.measure(qubit, clbit).map_err(to_py_err)?;
        Ok(Self { inner })
    }
    fn measure_all(&self) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner.measure_all().map_err(to_py_err)?;
        Ok(Self { inner })
    }
    fn reset(&self, qubit: usize) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner.reset(qubit).map_err(to_py_err)?;
        Ok(Self { inner })
    }
    fn barrier(&self, qubits: Vec<usize>) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner
            .push_op(qrt_core::Op::barrier(&qubits))
            .map_err(to_py_err)?;
        Ok(Self { inner })
    }

    fn __repr__(&self) -> String {
        format!(
            "Circuit(qubits={}, clbits={}, instructions={})",
            self.inner.qubits,
            self.inner.clbits,
            self.inner.instructions.len()
        )
    }
}

impl PyCircuit {
    fn gate(&self, gate: qrt_core::Gate, target: usize) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner.add_gate(gate, &[target]).map_err(to_py_err)?;
        Ok(Self { inner })
    }

    fn rotation(&self, gate: qrt_core::Gate, target: usize, angle: f64) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner
            .add_rotation(
                gate,
                target,
                qrt_core::Expr::constant(angle).map_err(to_py_err)?,
            )
            .map_err(to_py_err)?;
        Ok(Self { inner })
    }

    fn two_qubit(&self, gate: qrt_core::Gate, first: usize, second: usize) -> PyResult<Self> {
        let mut inner = self.inner.clone();
        inner.add_gate(gate, &[first, second]).map_err(to_py_err)?;
        Ok(Self { inner })
    }
}

#[pyclass(name = "Pauli")]
#[derive(Clone)]
pub struct PyPauli {
    label: String,
}

#[pymethods]
impl PyPauli {
    #[new]
    fn new(label: &str) -> PyResult<Self> {
        if label.is_empty()
            || !label
                .chars()
                .all(|c| matches!(c.to_ascii_uppercase(), 'I' | 'X' | 'Y' | 'Z'))
        {
            return Err(QrtInvalidInput::new_err(
                "Pauli label must contain only I, X, Y and Z",
            ));
        }
        Ok(Self {
            label: label.to_ascii_uppercase(),
        })
    }

    fn __repr__(&self) -> String {
        format!("Pauli('{}')", self.label)
    }
}

#[pyclass(name = "Policy")]
#[derive(Clone)]
pub struct PyPolicy {
    inner: ExecutionPolicy,
    backend: String,
}

#[pymethods]
impl PyPolicy {
    #[new]
    #[pyo3(signature = (mode="simulation", max_provider_cost_usd="0", max_shots=None, max_memory_bytes=None, max_wall_seconds=None, allow_approximation=false, objective="min-time", backend="auto"))]
    fn new(
        mode: &str,
        max_provider_cost_usd: &str,
        max_shots: Option<u64>,
        max_memory_bytes: Option<u64>,
        max_wall_seconds: Option<u64>,
        allow_approximation: bool,
        objective: &str,
        backend: &str,
    ) -> PyResult<Self> {
        let mode = parse_mode(mode)?;
        let objective = match objective {
            "min-time" | "time" => PlanObjective::MinTime,
            "min-cost" | "cost" => PlanObjective::MinCost,
            other => {
                return Err(QrtInvalidInput::new_err(format!(
                    "unknown objective '{other}'"
                )))
            }
        };
        if let Some(0) = max_shots {
            return Err(QrtInvalidInput::new_err("max_shots must be positive"));
        }
        if let Some(0) = max_memory_bytes {
            return Err(QrtInvalidInput::new_err(
                "max_memory_bytes must be positive",
            ));
        }
        if let Some(0) = max_wall_seconds {
            return Err(QrtInvalidInput::new_err(
                "max_wall_seconds must be positive",
            ));
        }
        Ok(Self {
            inner: ExecutionPolicy {
                mode,
                backend_allowlist: Vec::new(),
                max_wall_seconds,
                max_memory_bytes,
                max_shots,
                max_provider_cost_microusd: Some(parse_micros(max_provider_cost_usd)?),
                allow_approximation,
                objective,
            },
            backend: backend.to_string(),
        })
    }

    #[getter]
    fn mode(&self) -> &'static str {
        match self.inner.mode {
            ExecutionModePolicy::Simulation => "simulation",
            ExecutionModePolicy::Hardware => "hardware",
            ExecutionModePolicy::Either => "either",
        }
    }

    #[getter]
    fn max_provider_cost_microusd(&self) -> Option<u64> {
        self.inner.max_provider_cost_microusd
    }
}

#[pyclass(name = "Provenance")]
#[derive(Clone)]
pub struct PyProvenance {
    backend: String,
    mode: String,
    seed: Option<u64>,
    input_hash: String,
    compiled_hash: Option<String>,
    plan_hash: Option<String>,
    completed_shots: u64,
    mock: bool,
    notes: Vec<String>,
}

#[pymethods]
impl PyProvenance {
    #[getter]
    fn backend(&self) -> &str {
        &self.backend
    }
    #[getter]
    fn mode(&self) -> &str {
        &self.mode
    }
    #[getter]
    fn seed(&self) -> Option<u64> {
        self.seed
    }
    #[getter]
    fn input_hash(&self) -> &str {
        &self.input_hash
    }
    #[getter]
    fn compiled_hash(&self) -> Option<String> {
        self.compiled_hash.clone()
    }
    #[getter]
    fn plan_hash(&self) -> Option<String> {
        self.plan_hash.clone()
    }
    #[getter]
    fn completed_shots(&self) -> u64 {
        self.completed_shots
    }
    #[getter]
    fn mock(&self) -> bool {
        self.mock
    }
    #[getter]
    fn notes(&self) -> Vec<String> {
        self.notes.clone()
    }
    fn __repr__(&self) -> String {
        format!(
            "Provenance(backend='{}', mode='{}', seed={:?}, shots={})",
            self.backend, self.mode, self.seed, self.completed_shots
        )
    }
}

#[pyclass(name = "SampleResult")]
#[derive(Clone)]
pub struct PySampleResult {
    counts: BTreeMap<String, u64>,
    shots: u64,
    backend: String,
    provenance: PyProvenance,
}

#[pymethods]
impl PySampleResult {
    #[getter]
    fn counts<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let dict = PyDict::new(py);
        for (bits, count) in &self.counts {
            dict.set_item(bits, count)?;
        }
        Ok(dict)
    }
    #[getter]
    fn shots(&self) -> u64 {
        self.shots
    }
    #[getter]
    fn backend(&self) -> &str {
        &self.backend
    }
    #[getter]
    fn provenance(&self) -> PyProvenance {
        self.provenance.clone()
    }
    fn __repr__(&self) -> String {
        format!(
            "SampleResult(backend='{}', shots={}, outcomes={})",
            self.backend,
            self.shots,
            self.counts.len()
        )
    }
}

#[pyclass(name = "EstimateResult")]
#[derive(Clone)]
pub struct PyEstimateResult {
    value: f64,
    interval: Option<(f64, f64)>,
    confidence: Option<f64>,
    method: String,
    exact: bool,
    effective_shots: u64,
    stop_reason: Option<String>,
    provenance: PyProvenance,
}

#[pymethods]
impl PyEstimateResult {
    #[getter]
    fn value(&self) -> f64 {
        self.value
    }
    #[getter]
    fn interval(&self) -> Option<(f64, f64)> {
        self.interval
    }
    #[getter]
    fn confidence(&self) -> Option<f64> {
        self.confidence
    }
    #[getter]
    fn method(&self) -> &str {
        &self.method
    }
    #[getter]
    fn exact(&self) -> bool {
        self.exact
    }
    #[getter]
    fn effective_shots(&self) -> u64 {
        self.effective_shots
    }
    #[getter]
    fn stop_reason(&self) -> Option<String> {
        self.stop_reason.clone()
    }
    #[getter]
    fn provenance(&self) -> PyProvenance {
        self.provenance.clone()
    }
    fn __repr__(&self) -> String {
        format!(
            "EstimateResult(value={:.6}, exact={}, method='{}')",
            self.value, self.exact, self.method
        )
    }
}

fn provenance_from(outcome: &qrt_core::ExecutionOutcome) -> PyProvenance {
    let p = &outcome.provenance;
    PyProvenance {
        backend: p.selected_backend.clone(),
        mode: serde_json::to_value(p.mode)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string()),
        seed: p.seed,
        input_hash: p.input_hash.clone(),
        compiled_hash: p.compiled_hash.clone(),
        plan_hash: p.plan_hash.clone(),
        completed_shots: p.completed_shots,
        mock: p.mock,
        notes: p.notes.clone(),
    }
}

fn expectation_to_result(
    expectation: &Expectation,
    outcome: &qrt_core::ExecutionOutcome,
) -> PyEstimateResult {
    PyEstimateResult {
        value: expectation.value,
        interval: expectation.interval.map(|i| (i.lower, i.upper)),
        confidence: expectation.interval.map(|i| i.confidence),
        method: expectation.method.clone(),
        exact: expectation.exact,
        effective_shots: expectation.effective_shots,
        stop_reason: expectation.stop_reason.clone(),
        provenance: provenance_from(outcome),
    }
}

fn parse_backend_options(
    parameters: Option<&Bound<'_, PyDict>>,
) -> PyResult<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    if let Some(dict) = parameters {
        for (key, value) in dict.iter() {
            let name: String = key.extract()?;
            let val: String = value.extract()?;
            if name.is_empty() || name.len() > 128 || val.len() > 1024 {
                return Err(QrtInvalidInput::new_err("invalid backend option"));
            }
            values.insert(name, val);
        }
    }
    Ok(values)
}

fn circuit_parameters(parameters: Option<&Bound<'_, PyDict>>) -> PyResult<BTreeMap<String, f64>> {
    let mut values = BTreeMap::new();
    if let Some(dict) = parameters {
        for (key, value) in dict.iter() {
            let name: String = key.extract()?;
            let val: f64 = value.extract()?;
            if !val.is_finite() {
                return Err(QrtInvalidInput::new_err("parameter values must be finite"));
            }
            values.insert(name, val);
        }
    }
    Ok(values)
}

fn base_request(
    policy: Option<&PyPolicy>,
    seed: Option<u64>,
    parameters: &BTreeMap<String, f64>,
    desired: DesiredResult,
) -> PyResult<EngineRequest> {
    let mut request = EngineRequest::new(desired);
    if let Some(policy) = policy {
        request.policy = policy.inner.clone();
        request.backend = if policy.backend == "auto" {
            BackendSelection::Auto
        } else {
            BackendSelection::Id {
                id: policy.backend.clone(),
            }
        };
    }
    request.seed = seed;
    request.bindings = parameters.clone();
    Ok(request)
}

#[pyclass(name = "Runtime")]
pub struct PyRuntime {
    inner: QrtRuntime,
}

#[pymethods]
impl PyRuntime {
    #[staticmethod]
    fn local() -> PyResult<Self> {
        Ok(Self {
            inner: QrtRuntime::new(Limits::default()).map_err(to_py_err)?,
        })
    }

    #[staticmethod]
    fn with_store(path: &str) -> PyResult<Self> {
        Ok(Self {
            inner: QrtRuntime::with_store(Limits::default(), std::path::Path::new(path))
                .map_err(to_py_err)?,
        })
    }

    #[pyo3(signature = (circuit, shots=1024, seed=None, policy=None, parameters=None, backend_options=None))]
    fn sample(
        &self,
        py: Python<'_>,
        circuit: &PyCircuit,
        shots: u64,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PySampleResult> {
        let parameters = circuit_parameters(parameters)?;
        let mut request = base_request(policy, seed, &parameters, DesiredResult::Counts { shots })?;
        request.backend_options = parse_backend_options(backend_options)?;
        let circuit_inner = circuit.inner.clone();
        let report = py
            .allow_threads(|| self.inner.run(&circuit_inner, &request))
            .map_err(to_py_err)?;
        match &report.outcome.result {
            qrt_core::ExecutionResult::Counts { counts } => Ok(PySampleResult {
                counts: counts.counts.clone(),
                shots: counts.shots,
                backend: report.outcome.provenance.selected_backend.clone(),
                provenance: provenance_from(&report.outcome),
            }),
            _ => Err(QrtInternal::new_err("runtime returned a non-counts result")),
        }
    }

    #[pyo3(signature = (circuit, observable, shots=None, abs_error=None, confidence=0.95, max_shots=50_000, seed=None, policy=None, parameters=None, backend_options=None))]
    fn expect(
        &self,
        py: Python<'_>,
        circuit: &PyCircuit,
        observable: &Bound<'_, PyAny>,
        shots: Option<u64>,
        abs_error: Option<f64>,
        confidence: f64,
        max_shots: u64,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyEstimateResult> {
        let label = if let Ok(pauli) = observable.extract::<PyRef<'_, PyPauli>>() {
            pauli.label.clone()
        } else if let Ok(text) = observable.extract::<String>() {
            text
        } else {
            return Err(QrtInvalidInput::new_err(
                "observable must be a Pauli or a Pauli label string",
            ));
        };
        let observable = PauliSum::parse(&label, circuit.inner.qubits, None).map_err(to_py_err)?;
        let estimation = if let Some(epsilon) = abs_error {
            EstimationMode::Adaptive {
                epsilon,
                confidence,
                max_shots,
                min_shots: 100.min(max_shots),
                max_looks: 16,
            }
        } else if let Some(shots) = shots {
            EstimationMode::FixedShot { shots, confidence }
        } else {
            EstimationMode::Exact
        };
        let parameters = circuit_parameters(parameters)?;
        let mut request = base_request(
            policy,
            seed,
            &parameters,
            DesiredResult::Expectation {
                observable,
                estimation,
            },
        )?;
        request.backend_options = parse_backend_options(backend_options)?;
        if request.policy.max_shots.is_none() {
            request.policy.max_shots = Some(max_shots);
        }
        let circuit_inner = circuit.inner.clone();
        let report = py
            .allow_threads(|| self.inner.run(&circuit_inner, &request))
            .map_err(to_py_err)?;
        match &report.outcome.result {
            qrt_core::ExecutionResult::Expectation { expectation } => {
                Ok(expectation_to_result(expectation, &report.outcome))
            }
            _ => Err(QrtInternal::new_err(
                "runtime returned a non-expectation result",
            )),
        }
    }

    fn analyze<'py>(&self, py: Python<'py>, circuit: &PyCircuit) -> PyResult<Bound<'py, PyDict>> {
        let analysis = self.inner.analyze(&circuit.inner).map_err(to_py_err)?;
        let dict = PyDict::new(py);
        dict.set_item("qubits", analysis.qubits)?;
        dict.set_item("clbits", analysis.clbits)?;
        dict.set_item("instructions", analysis.instructions)?;
        dict.set_item("depth", analysis.depth)?;
        dict.set_item("gates", analysis.gates)?;
        dict.set_item("two_qubit_gates", analysis.two_qubit_gates)?;
        dict.set_item("clifford", analysis.clifford)?;
        dict.set_item("measurements", analysis.measurements)?;
        dict.set_item(
            "has_mid_circuit_measurement",
            analysis.has_mid_circuit_measurement,
        )?;
        dict.set_item("method_candidates", analysis.method_candidates)?;
        Ok(dict)
    }

    fn backends<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(py);
        for backend in self.inner.backends() {
            let dict = PyDict::new(py);
            dict.set_item("id", backend.capabilities.id)?;
            dict.set_item("available", backend.available)?;
            dict.set_item("reason", backend.availability_reason)?;
            dict.set_item(
                "methods",
                backend
                    .capabilities
                    .methods
                    .iter()
                    .map(|m| m.as_str())
                    .collect::<Vec<_>>(),
            )?;
            dict.set_item("max_qubits", backend.capabilities.max_qubits)?;
            dict.set_item("max_shots", backend.capabilities.max_shots)?;
            list.append(dict)?;
        }
        Ok(list)
    }

    fn close(&self) {}
}

#[pymodule]
fn _qrt(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyCircuit>()?;
    m.add_class::<PyPauli>()?;
    m.add_class::<PyPolicy>()?;
    m.add_class::<PyRuntime>()?;
    m.add_class::<PySampleResult>()?;
    m.add_class::<PyEstimateResult>()?;
    m.add_class::<PyProvenance>()?;
    m.add("IR_VERSION", IR_VERSION)?;
    m.add("RUNTIME_VERSION", qrt_core::RUNTIME_VERSION)?;
    m.add("QrtError", m.py().get_type::<QrtError>())?;
    m.add("QrtInvalidInput", m.py().get_type::<QrtInvalidInput>())?;
    m.add("QrtUnsupported", m.py().get_type::<QrtUnsupported>())?;
    m.add("QrtBudget", m.py().get_type::<QrtBudget>())?;
    m.add("QrtTimeout", m.py().get_type::<QrtTimeout>())?;
    m.add("QrtCancelled", m.py().get_type::<QrtCancelled>())?;
    m.add(
        "QrtUnknownSubmission",
        m.py().get_type::<QrtUnknownSubmission>(),
    )?;
    m.add(
        "QrtBackendUnavailable",
        m.py().get_type::<QrtBackendUnavailable>(),
    )?;
    m.add("QrtStorage", m.py().get_type::<QrtStorage>())?;
    m.add("QrtSecurity", m.py().get_type::<QrtSecurity>())?;
    m.add("QrtInternal", m.py().get_type::<QrtInternal>())?;
    Ok(())
}
