//! PyO3 SDK. Native execution releases the GIL; all quantum semantics stay in
//! the shared Rust core. Typed errors are mapped to Python exception classes.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use serde_json::Value as JsonValue;

use qrt_core::{Circuit, ErrorKind, Expectation, Limits, PauliSum, RuntimeError, IR_VERSION};
use qrt_engine::executor::{JobService, ServiceConfig};
use qrt_engine::request::{
    AllocationPolicy, BackendSelection, DesiredResult, EstimationMode, ExecutionModePolicy,
    ExecutionPolicy, ExecutionRequest as EngineRequest, ExecutionScope, GraphOptions,
    ObjectiveWeights, PlanObjective, POLICY_SCHEMA_VERSION,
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

fn json_to_py(py: Python<'_>, value: &JsonValue) -> PyResult<PyObject> {
    Ok(match value {
        JsonValue::Null => py.None(),
        JsonValue::Bool(value) => value.into_py(py),
        JsonValue::Number(number) => {
            if let Some(value) = number.as_i64() {
                value.into_py(py)
            } else if let Some(value) = number.as_u64() {
                value.into_py(py)
            } else {
                number.as_f64().unwrap_or(0.0).into_py(py)
            }
        }
        JsonValue::String(value) => value.into_py(py),
        JsonValue::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(json_to_py(py, item)?)?;
            }
            list.into_any().unbind()
        }
        JsonValue::Object(map) => {
            let dict = PyDict::new(py);
            for (key, item) in map {
                dict.set_item(key, json_to_py(py, item)?)?;
            }
            dict.into_any().unbind()
        }
    })
}

fn json_to_dict<'py>(py: Python<'py>, value: &JsonValue) -> PyResult<Bound<'py, PyDict>> {
    json_to_py(py, value)?
        .into_bound(py)
        .downcast_into::<PyDict>()
        .map_err(|_| QrtInternal::new_err("serialized value is not an object"))
}

fn json_to_list<'py>(py: Python<'py>, value: &JsonValue) -> PyResult<Bound<'py, PyList>> {
    json_to_py(py, value)?
        .into_bound(py)
        .downcast_into::<PyList>()
        .map_err(|_| QrtInternal::new_err("serialized value is not a list"))
}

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

    /// Simulate a bound, unmeasured circuit on CPU. Bit zero indexes qubit zero.
    /// Returns owned complex amplitudes. Limited to 20 qubits for Python export.
    fn statevector(&self, py: Python<'_>) -> PyResult<Vec<PyObject>> {
        if self.inner.qubits > 20 {
            return Err(QrtInvalidInput::new_err(
                "statevector export supports at most 20 qubits",
            ));
        }
        let state = py
            .allow_threads(|| {
                qrt_sim::unitary_state(
                    &self.inner,
                    qrt_sim::KernelMode::Optimized,
                    &Limits::default(),
                    &qrt_core::CancelToken::new(),
                )
            })
            .map_err(to_py_err)?;
        Ok(state
            .data
            .into_iter()
            .map(|z| {
                pyo3::types::PyComplex::from_doubles(py, z.re, z.im)
                    .into_any()
                    .unbind()
            })
            .collect())
    }

    /// Binary little-endian complex128 state plus validated continuation metadata.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature=(stop=None,metadata=None,state=None,initial=None,max_bytes=67108864,*,seed=None,noise=None))]
    fn checkpoint<'py>(
        &self,
        py: Python<'py>,
        stop: Option<usize>,
        metadata: Option<&str>,
        state: Option<&[u8]>,
        initial: Option<&[u8]>,
        max_bytes: u64,
        seed: Option<u64>,
        noise: Option<(usize, String, f64)>,
    ) -> PyResult<Bound<'py, PyDict>> {
        if metadata.is_some() != state.is_some() {
            return Err(QrtInvalidInput::new_err("supply both metadata and state"));
        }
        if !(65536..=4294967296).contains(&max_bytes) || (noise.is_some() && seed.is_none()) {
            return Err(QrtInvalidInput::new_err(
                "budget must be 64 KiB to 4 GiB, noise requires an explicit seed",
            ));
        }
        let noise = noise.map(|(wire, model, probability)| qrt_sim::trajectory::Noise {
            wire,
            model,
            probability,
        });
        let limits = Limits {
            max_state_bytes: max_bytes,
            ..Limits::default()
        };
        let cp = py
            .allow_threads(|| {
                qrt_sim::checkpoint::continue_cpu(
                    &self.inner,
                    stop.unwrap_or(self.inner.instructions.len()),
                    metadata.zip(state),
                    initial,
                    &limits,
                    &qrt_core::CancelToken::new(),
                    seed.map(|s| (s, noise)),
                )
            })
            .map_err(to_py_err)?;
        let out = PyDict::new(py);
        out.set_item("metadata", cp.metadata)?;
        let copy = std::time::Instant::now();
        out.set_item("state", pyo3::types::PyBytes::new(py, &cp.state))?;
        let copy_ns = copy.elapsed().as_nanos();
        let timing = PyDict::new(py);
        for (key, value) in ["validate", "load", "execute", "export", "header"]
            .into_iter()
            .zip(cp.timing_ns)
        {
            timing.set_item(key, value)?;
        }
        timing.set_item("python_copy", copy_ns)?;
        out.set_item("timing_ns", timing)?;
        out.set_item(
            "estimated_bytes",
            limits.state_vector_bytes(self.inner.qubits),
        )?;
        out.set_item("executed", cp.executed)?;
        out.set_item("restored", cp.restored)?;
        Ok(out)
    }

    #[staticmethod]
    fn from_qasm2(source: &str) -> PyResult<Self> {
        Ok(Self {
            inner: qrt_core::qasm::parse_qasm2(source, &Limits::default()).map_err(to_py_err)?,
        })
    }
    fn to_qasm2(&self) -> PyResult<String> {
        qrt_core::qasm::export_qasm2(&self.inner).map_err(to_py_err)
    }
    #[pyo3(signature=(profile="adaptive",cancel=true,merge=true))]
    fn optimize<'py>(
        &self,
        py: Python<'py>,
        profile: &str,
        cancel: bool,
        merge: bool,
    ) -> PyResult<(Self, Bound<'py, PyDict>)> {
        let (inner, report) = py
            .allow_threads(|| {
                qrt_engine::compiler::optimize_report(
                    &self.inner,
                    &Limits::default(),
                    profile,
                    Some((cancel, merge)),
                )
            })
            .map_err(to_py_err)?;
        Ok((
            Self { inner },
            json_to_dict(py, &serde_json::json!(report))?,
        ))
    }
    #[pyo3(signature=(target="line"))]
    fn lower<'py>(&self, py: Python<'py>, target: &str) -> PyResult<(Self, Bound<'py, PyDict>)> {
        use qrt_engine::capabilities::Connectivity;
        let topology = match target {
            "line" => Connectivity::Line,
            "directional" => Connectivity::LineDirectional,
            "full" => Connectivity::Full,
            _ => {
                return Err(QrtInvalidInput::new_err(
                    "expected full, line or directional",
                ))
            }
        };
        let out = py
            .allow_threads(|| {
                qrt_engine::compiler::compile_for_target(&self.inner, topology, &Limits::default())
            })
            .map_err(to_py_err)?;
        let report = serde_json::json!({"logical_to_physical":out.logical_to_physical,"physical_to_logical":out.physical_to_logical,"steps":out.steps});
        Ok((Self { inner: out.circuit }, json_to_dict(py, &report)?))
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

    /// Logical (qubit, clbit) measurement pairs in program order. Used by the
    /// optional Qiskit input bridge to validate classical-bit mapping before
    /// execution; no physical layout is implied.
    fn measurements(&self) -> Vec<(usize, usize)> {
        self.inner
            .instructions
            .iter()
            .filter_map(|instruction| match &instruction.op {
                qrt_core::Op::Measure { qubit, clbit } => Some((*qubit, *clbit)),
                _ => None,
            })
            .collect()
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
    #[pyo3(signature = (mode="simulation", max_provider_cost_usd="0", max_shots=None, max_memory_bytes=None, max_wall_seconds=None, allow_approximation=false, allow_external_engines=false, objective="balanced", backend="auto", allocation="single", scope="any", cost_weight=None, time_weight=None, quality_weight=None, max_abs_error=None, min_quality_confidence=None))]
    fn new(
        mode: &str,
        max_provider_cost_usd: &str,
        max_shots: Option<u64>,
        max_memory_bytes: Option<u64>,
        max_wall_seconds: Option<u64>,
        allow_approximation: bool,
        allow_external_engines: bool,
        objective: &str,
        backend: &str,
        allocation: &str,
        scope: &str,
        cost_weight: Option<f64>,
        time_weight: Option<f64>,
        quality_weight: Option<f64>,
        max_abs_error: Option<f64>,
        min_quality_confidence: Option<f64>,
    ) -> PyResult<Self> {
        let mode = parse_mode(mode)?;
        let objective = PlanObjective::parse(objective).map_err(to_py_err)?;
        let allocation = AllocationPolicy::parse(allocation).map_err(to_py_err)?;
        let scope = ExecutionScope::parse(scope).map_err(to_py_err)?;
        let custom_weights = match (cost_weight, time_weight, quality_weight) {
            (None, None, None) => None,
            (cost, time, quality) => Some(
                ObjectiveWeights::new(
                    cost.unwrap_or(0.0),
                    time.unwrap_or(0.0),
                    quality.unwrap_or(0.0),
                )
                .map_err(to_py_err)?,
            ),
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
        let policy = ExecutionPolicy {
            schema_version: POLICY_SCHEMA_VERSION,
            mode,
            backend_allowlist: Vec::new(),
            max_wall_seconds,
            max_memory_bytes,
            max_shots,
            max_provider_cost_microusd: Some(parse_micros(max_provider_cost_usd)?),
            allow_approximation,
            allow_external_engines,
            objective,
            custom_weights,
            allocation,
            scope,
            max_abs_error,
            min_quality_confidence,
        };
        policy.validate().map_err(to_py_err)?;
        Ok(Self {
            inner: policy,
            backend: backend.to_string(),
        })
    }

    #[staticmethod]
    fn from_file(path: &str) -> PyResult<Self> {
        let metadata = std::fs::metadata(path)
            .map_err(|_| QrtStorage::new_err("policy file cannot be read"))?;
        if metadata.len() > 1024 * 1024 {
            return Err(QrtBudget::new_err(
                "policy file exceeds the 1 MiB configuration limit",
            ));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|_| QrtStorage::new_err("policy file cannot be read"))?;
        let mut value: JsonValue = serde_json::from_str(&text).map_err(|error| {
            QrtInvalidInput::new_err(format!("policy file is invalid: {error}"))
        })?;
        if let Some(objective) = value
            .as_object_mut()
            .and_then(|object| object.get_mut("objective"))
        {
            if let Some(text) = objective.as_str() {
                let normalized = text.replace('-', "_");
                *objective = JsonValue::String(normalized);
            }
        }
        let inner: ExecutionPolicy = serde_json::from_value(value).map_err(|error| {
            QrtInvalidInput::new_err(format!("policy file is invalid: {error}"))
        })?;
        inner.validate().map_err(to_py_err)?;
        Ok(Self {
            inner,
            backend: "auto".to_string(),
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

    #[getter]
    fn max_shots(&self) -> Option<u64> {
        self.inner.max_shots
    }

    #[getter]
    fn max_memory_bytes(&self) -> Option<u64> {
        self.inner.max_memory_bytes
    }

    #[getter]
    fn max_wall_seconds(&self) -> Option<u64> {
        self.inner.max_wall_seconds
    }

    #[getter]
    fn allow_approximation(&self) -> bool {
        self.inner.allow_approximation
    }

    #[getter]
    fn allow_external_engines(&self) -> bool {
        self.inner.allow_external_engines
    }

    #[getter]
    fn objective(&self) -> &'static str {
        match self.inner.objective {
            PlanObjective::Balanced => "balanced",
            PlanObjective::MaxPerformance => "max-performance",
            PlanObjective::MinCost => "min-cost",
            PlanObjective::MaxAccuracy => "max-accuracy",
            PlanObjective::Custom => "custom",
            PlanObjective::MinTime => "min-time",
        }
    }

    #[getter]
    fn allocation(&self) -> &'static str {
        self.inner.allocation.as_str()
    }

    #[getter]
    fn scope(&self) -> &'static str {
        self.inner.scope.as_str()
    }

    #[getter]
    fn custom_weights(&self) -> Option<(f64, f64, f64)> {
        self.inner
            .custom_weights
            .as_ref()
            .map(|weights| (weights.cost, weights.time, weights.quality))
    }

    #[getter]
    fn max_abs_error(&self) -> Option<f64> {
        self.inner.max_abs_error
    }

    #[getter]
    fn min_quality_confidence(&self) -> Option<f64> {
        self.inner.min_quality_confidence
    }

    #[getter]
    fn backend(&self) -> &str {
        &self.backend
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

fn graph_options(graph: Option<&Bound<'_, PyDict>>) -> PyResult<GraphOptions> {
    match graph {
        None => Ok(GraphOptions::default()),
        Some(value) => {
            let py = value.py();
            let json_module = py.import("json")?;
            let encoded: String = json_module.call_method1("dumps", (value,))?.extract()?;
            serde_json::from_str(&encoded).map_err(|error| {
                QrtInvalidInput::new_err(format!("invalid graph options: {error}"))
            })
        }
    }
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

fn qir_importer_available() -> bool {
    if std::env::var_os("QRT_QIR_PYTHON")
        .or_else(|| std::env::var_os("QRT_TOOLS_PYTHON"))
        .is_some_and(|value| !value.is_empty())
    {
        return true;
    }
    let candidate = if cfg!(windows) {
        std::path::Path::new(".venv-tools")
            .join("Scripts")
            .join("python.exe")
    } else {
        std::path::Path::new(".venv-tools")
            .join("bin")
            .join("python")
    };
    candidate.exists()
}

fn feature_report_value(runtime: &QrtRuntime) -> JsonValue {
    let doctor = runtime.doctor();
    let backends: Vec<JsonValue> = runtime
        .backends()
        .into_iter()
        .map(|entry| {
            let caps = entry.capabilities;
            serde_json::json!({
                "id": caps.id,
                "kind": caps.kind,
                "available": entry.available,
                "reason": entry.availability_reason,
                "methods": caps.methods.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
                "results": caps.results.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
                "max_qubits": caps.max_qubits,
                "max_shots": caps.max_shots,
                "precision": caps.precision,
                "supports_mid_circuit": caps.supports_mid_circuit,
                "supports_reset": caps.supports_reset,
                "supports_conditionals": caps.supports_conditionals,
                "live": caps.live,
            })
        })
        .collect();
    let has_method = |method: &str| {
        backends.iter().any(|backend| {
            backend
                .get("available")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
                && backend
                    .get("methods")
                    .and_then(|value| value.as_array())
                    .map(|items| items.iter().any(|item| item.as_str() == Some(method)))
                    .unwrap_or(false)
        })
    };
    let providers = qrt_engine::providers::provider_statuses(None)
        .unwrap_or_default()
        .into_iter()
        .map(|status| {
            serde_json::json!({
                "id": status.id,
                "state": status.state,
                "sdk_installed": status.sdk_installed,
                "configured": status.configured,
                "enabled": status.enabled,
                "offline_contract_verified": status.offline_contract_verified,
                "live_configured": status.live_configured,
                "live_verified": status.live_verified,
                "authorization_required": status.authorization_required,
                "credential_present": status.credential_present,
            })
        })
        .collect::<Vec<_>>();
    let mut optional_capabilities = Vec::new();
    for (kind, method, id) in [
        ("noise", "aer-noise", "local-aer-noise"),
        ("mps", "aer-mps", "local-aer-mps"),
        (
            "aer_statevector",
            "aer-statevector",
            "local-aer-statevector",
        ),
        ("gpu", "cuda-statevector", "local-gpu-statevector"),
    ] {
        let backend = backends
            .iter()
            .find(|backend| backend.get("id").and_then(|value| value.as_str()) == Some(id));
        optional_capabilities.push(serde_json::json!({
            "id": id,
            "kind": kind,
            "available": backend
                .and_then(|backend| backend.get("available"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            "detail": backend
                .and_then(|backend| backend.get("reason"))
                .and_then(|value| value.as_str())
                .unwrap_or("backend is not registered in this build"),
            "method": method,
        }));
    }
    for status in &providers {
        optional_capabilities.push(serde_json::json!({
            "id": status.get("id"),
            "kind": "provider",
            "available": status
                .get("offline_contract_verified")
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
                && status
                    .get("enabled")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(true),
            "detail": status.get("state"),
            "live_verified": status.get("live_verified"),
            "credential_present": status.get("credential_present"),
        }));
    }
    let cudaq = qrt_engine::advanced::cudaq_status();
    optional_capabilities.push(serde_json::json!({
        "id": "local-cudaq",
        "kind": "external_engine",
        "available": cudaq.get("available").and_then(|value| value.as_bool()).unwrap_or(false),
        "detail": cudaq.get("reason").cloned().unwrap_or(JsonValue::Null),
        "method": "cudaq-statevector",
        "claim": cudaq.get("claim").cloned().unwrap_or(JsonValue::Null),
    }));
    optional_capabilities.push(serde_json::json!({
        "id": "local-stim-clifford",
        "kind": "external_engine",
        "available": false,
        "detail": "no parity-certified Stim execution backend is registered; pinned Stim remains an oracle/benchmark dependency",
        "method": "stim-clifford",
    }));
    let qir = qir_importer_available();
    serde_json::json!({
        "schema": "qrt-features/1",
        "api_version": "1.0.0",
        "runtime_version": qrt_core::RUNTIME_VERSION,
        "ir_version": qrt_core::IR_VERSION,
        "envelopes": {"cli": "qrt-cli/1", "http": "qrt-server/1"},
        "inputs": {
            "qasm": {"supported": true, "schema": "qrt-qasm/1", "dialect": "OpenQASM 3.0 documented subset"},
            "qir": {
                "supported": qir,
                "schema": "qrt-qir/1",
                "formats": ["ll", "bc"],
                "detail": if qir {
                    "pinned PyQIR bridge detected; static Base-style subset only, no JIT"
                } else {
                    "QIR importer tool environment not detected; install optional pinned tools"
                },
            },
            "json_ir": {"supported": true, "schema": "qrt-ir/1"},
            "qiskit": {"supported": true, "mode": "optional Python conversion; pip install qiskit", "validation": "logical qubit/clbit index and measurement mapping"},
        },
        "methods": {
            "statevector": true,
            "stabilizer": true,
            "noise": has_method("aer-noise"),
            "mps": has_method("aer-mps"),
            "aer_statevector": has_method("aer-statevector"),
            "gpu": has_method("cuda-statevector"),
            "cudaq": has_method("cudaq-statevector"),
        },
        "backends": backends,
        "optional_capabilities": optional_capabilities,
        "providers": providers,
        "jobs": {
            "durable_store_configured": doctor.store_configured,
            "durable_jobs": true,
            "cancellation": true,
            "asynchronous_service": true,
            "result_retrieval": true,
        },
        "server": {
            "default_bind": "loopback-single-user",
            "tls_mode_compiled": true,
            "multi_user_auth_compiled": true,
            "non_loopback_requires_tls_and_auth": true,
        },
        "policy": {
            "schema_version": qrt_engine::request::POLICY_SCHEMA_VERSION,
            "default_mode": "simulation",
            "modes": ["simulation", "hardware", "either"],
            "default_max_provider_cost_microusd": 0,
            "default_objective": "balanced",
            "default_allocation": "single",
            "objectives": ["balanced", "max-performance", "min-cost", "max-accuracy", "custom", "min-time"],
            "allocations": ["single", "split", "noise-aware-split", "redundant-validation", "adaptive", "hybrid", "failover"],
            "scopes": ["any", "local-only", "qpu-only"],
            "config_file_supported": true,
        },
        "external_execution": {
            "enabled_by_default": false,
            "live_provider_submit_default": "dry_run",
            "requires_explicit_authorization": true,
            "no_network_in_local_default": true,
        },
        "limits": doctor.limits,
        "notes": [
            "Feature discovery is descriptive; unavailable capabilities fail closed.",
            "No credentials, environment dumps or hardware results are included."
        ],
    })
}

#[pyclass(name = "Runtime")]
pub struct PyRuntime {
    inner: Arc<QrtRuntime>,
    service: Mutex<Option<JobService>>,
}

impl PyRuntime {
    fn ensure_service(&self) -> PyResult<std::sync::MutexGuard<'_, Option<JobService>>> {
        let mut guard = self
            .service
            .lock()
            .map_err(|_| QrtInternal::new_err("runtime job service state is poisoned"))?;
        if guard.is_none() {
            if self.inner.store().is_none() {
                return Err(QrtStorage::new_err(
                    "durable jobs require Runtime.with_store(path)",
                ));
            }
            let config = ServiceConfig {
                max_cost_microusd: qrt_engine::providers::configured_provider_budget(None)
                    .unwrap_or(0),
                ..ServiceConfig::default()
            };
            let service = JobService::new(self.inner.clone(), config).map_err(to_py_err)?;
            *guard = Some(service);
        }
        Ok(guard)
    }

    fn with_service<R>(&self, f: impl FnOnce(&JobService) -> qrt_core::Result<R>) -> PyResult<R> {
        let guard = self.ensure_service()?;
        let service = guard
            .as_ref()
            .ok_or_else(|| QrtInternal::new_err("job service is not initialized"))?;
        f(service).map_err(to_py_err)
    }
}

impl Drop for PyRuntime {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.service.lock() {
            if let Some(service) = guard.as_mut() {
                service.shutdown();
            }
            *guard = None;
        }
    }
}

#[pymethods]
impl PyRuntime {
    #[staticmethod]
    fn local() -> PyResult<Self> {
        Ok(Self {
            inner: Arc::new(QrtRuntime::new(Limits::default()).map_err(to_py_err)?),
            service: Mutex::new(None),
        })
    }

    #[staticmethod]
    fn with_store(path: &str) -> PyResult<Self> {
        Ok(Self {
            inner: Arc::new(
                QrtRuntime::with_store(Limits::default(), std::path::Path::new(path))
                    .map_err(to_py_err)?,
            ),
            service: Mutex::new(None),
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

    fn features<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let value = feature_report_value(&self.inner);
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (circuit, shots=1000, seed=None, policy=None, parameters=None, backend_options=None, graph=None))]
    fn plan<'py>(
        &self,
        py: Python<'py>,
        circuit: &PyCircuit,
        shots: u64,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
        graph: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let parameters = circuit_parameters(parameters)?;
        let mut request = base_request(policy, seed, &parameters, DesiredResult::Counts { shots })?;
        request.backend_options = parse_backend_options(backend_options)?;
        request.graph = graph_options(graph)?;
        let circuit_inner = circuit.inner.clone();
        if !matches!(request.policy.allocation, AllocationPolicy::Single) {
            let graph = py
                .allow_threads(|| self.inner.plan_graph(&circuit_inner, &request))
                .map_err(to_py_err)?;
            let graph_hash = graph.hash().map_err(to_py_err)?;
            let mode = graph.mode;
            let nodes = graph.nodes.clone();
            let decision_trace = graph.decision_trace.clone();
            let distinct_targets = graph.distinct_resource_keys();
            let value = serde_json::json!({
                "graph": graph,
                "graph_hash": graph_hash,
                "plan_hash": graph_hash,
                "allocation": mode,
                "nodes": nodes,
                "decision_trace": decision_trace,
                "distinct_targets": distinct_targets,
            });
            return json_to_dict(py, &value);
        }
        let prepared = py
            .allow_threads(|| self.inner.prepare_job(&circuit_inner, &request))
            .map_err(to_py_err)?;
        let value = serde_json::json!({
            "plan": prepared.plan,
            "plan_hash": prepared.plan_hash,
            "compiled_hash": prepared.plan.compiled_hash,
            "explanation": prepared.plan.decision_reason,
            "decision_trace": prepared.plan.decision_trace,
            "frontier": prepared.plan.frontier,
            "baseline_backend": prepared.plan.baseline_backend,
            "baseline_reason": prepared.plan.baseline_reason,
            "objective": prepared.plan.objective,
            "allocation": prepared.plan.allocation,
            "scope": prepared.plan.scope,
            "manual_selection": prepared.plan.manual_selection,
            "compilation": prepared.compiled.steps,
        });
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (circuit, shots=1000, seed=None, policy=None, parameters=None, backend_options=None, graph=None))]
    fn plan_graph<'py>(
        &self,
        py: Python<'py>,
        circuit: &PyCircuit,
        shots: u64,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
        graph: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let parameters = circuit_parameters(parameters)?;
        let mut request = base_request(policy, seed, &parameters, DesiredResult::Counts { shots })?;
        request.backend_options = parse_backend_options(backend_options)?;
        request.graph = graph_options(graph)?;
        let circuit_inner = circuit.inner.clone();
        let graph = py
            .allow_threads(|| self.inner.plan_graph(&circuit_inner, &request))
            .map_err(to_py_err)?;
        let graph_hash = graph.hash().map_err(to_py_err)?;
        let mode = graph.mode;
        let value = serde_json::json!({
            "graph": graph,
            "graph_hash": graph_hash,
            "allocation": mode,
        });
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (circuit, shots=1000, seed=None, policy=None, parameters=None, backend_options=None, graph=None))]
    fn execute<'py>(
        &self,
        py: Python<'py>,
        circuit: &PyCircuit,
        shots: u64,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
        graph: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let parameters = circuit_parameters(parameters)?;
        let mut request = base_request(policy, seed, &parameters, DesiredResult::Counts { shots })?;
        request.backend_options = parse_backend_options(backend_options)?;
        request.graph = graph_options(graph)?;
        let circuit_inner = circuit.inner.clone();
        let execution = py
            .allow_threads(|| self.inner.run_graph(&circuit_inner, &request))
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&execution)
            .map_err(|_| QrtInternal::new_err("graph execution serialization failed"))?;
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (job_id))]
    fn graph_result<'py>(&self, py: Python<'py>, job_id: &str) -> PyResult<Bound<'py, PyDict>> {
        let execution = py
            .allow_threads(|| self.inner.graph_execution(job_id))
            .map_err(to_py_err)?
            .ok_or_else(|| QrtStorage::new_err("graph result is not available for this job"))?;
        let value = serde_json::to_value(&execution)
            .map_err(|_| QrtInternal::new_err("graph execution serialization failed"))?;
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (circuit, shots, split_shots, seed=None, policy=None, parameters=None, backend_options=None))]
    fn plan_split<'py>(
        &self,
        py: Python<'py>,
        circuit: &PyCircuit,
        shots: u64,
        split_shots: Vec<u64>,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let parameters = circuit_parameters(parameters)?;
        let mut request = base_request(policy, seed, &parameters, DesiredResult::Counts { shots })?;
        request.backend_options = parse_backend_options(backend_options)?;
        if request.policy.allocation.is_single() {
            request.policy.allocation = AllocationPolicy::Split;
        }
        let circuit_inner = circuit.inner.clone();
        let plan = py
            .allow_threads(|| {
                self.inner
                    .plan_split(&circuit_inner, &request, &split_shots)
            })
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&plan)
            .map_err(|_| QrtInternal::new_err("split plan serialization failed"))?;
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (circuit, shots, split_shots, seed=None, policy=None, parameters=None, backend_options=None))]
    fn run_split<'py>(
        &self,
        py: Python<'py>,
        circuit: &PyCircuit,
        shots: u64,
        split_shots: Vec<u64>,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let parameters = circuit_parameters(parameters)?;
        let mut request = base_request(policy, seed, &parameters, DesiredResult::Counts { shots })?;
        request.backend_options = parse_backend_options(backend_options)?;
        if request.policy.allocation.is_single() {
            request.policy.allocation = AllocationPolicy::Split;
        }
        let circuit_inner = circuit.inner.clone();
        let execution = py
            .allow_threads(|| self.inner.run_split(&circuit_inner, &request, &split_shots))
            .map_err(to_py_err)?;
        let qea_children = self
            .inner
            .qea_split(&execution, "local")
            .map_err(to_py_err)?;
        let mut value = serde_json::to_value(&execution)
            .map_err(|_| QrtInternal::new_err("split execution serialization failed"))?;
        value["qea_children"] = serde_json::to_value(&qea_children)
            .map_err(|_| QrtInternal::new_err("split QEA serialization failed"))?;
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (circuit, shots=1024, seed=None, policy=None, parameters=None, backend_options=None, measure_all=false))]
    fn submit(
        &self,
        py: Python<'_>,
        circuit: &PyCircuit,
        shots: u64,
        seed: Option<u64>,
        policy: Option<&PyPolicy>,
        parameters: Option<&Bound<'_, PyDict>>,
        backend_options: Option<&Bound<'_, PyDict>>,
        measure_all: bool,
    ) -> PyResult<String> {
        let parameters = circuit_parameters(parameters)?;
        let mut circuit_inner = circuit.inner.clone();
        if measure_all {
            circuit_inner.measure_all().map_err(to_py_err)?;
        }
        let mut request = base_request(policy, seed, &parameters, DesiredResult::Counts { shots })?;
        request.backend_options = parse_backend_options(backend_options)?;
        if !matches!(request.policy.allocation, AllocationPolicy::Single) {
            let (id, _execution) = py
                .allow_threads(|| self.inner.submit_graph(&circuit_inner, &request))
                .map_err(to_py_err)?;
            return Ok(id.to_string());
        }
        py.allow_threads(|| self.with_service(|service| service.submit(&circuit_inner, &request)))
            .map(|id| id.to_string())
    }

    #[pyo3(signature = (job_id, timeout_seconds=30.0))]
    fn wait_job<'py>(
        &self,
        py: Python<'py>,
        job_id: &str,
        timeout_seconds: f64,
    ) -> PyResult<Bound<'py, PyDict>> {
        if !(0.0 < timeout_seconds && timeout_seconds <= 86_400.0) {
            return Err(QrtInvalidInput::new_err(
                "timeout_seconds must be in (0, 86400]",
            ));
        }
        let id = job_id.to_string();
        let record = py.allow_threads(|| {
            self.with_service(|service| service.wait(&id, Duration::from_secs_f64(timeout_seconds)))
        })?;
        let value = serde_json::to_value(&record)
            .map_err(|_| QrtInternal::new_err("job serialization failed"))?;
        json_to_dict(py, &value)
    }

    fn job<'py>(&self, py: Python<'py>, job_id: &str) -> PyResult<Bound<'py, PyDict>> {
        let record = py
            .allow_threads(|| self.inner.get_job(job_id))
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&record)
            .map_err(|_| QrtInternal::new_err("job serialization failed"))?;
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (job_id, tenant="local"))]
    fn qea<'py>(
        &self,
        py: Python<'py>,
        job_id: &str,
        tenant: &str,
    ) -> PyResult<Bound<'py, PyDict>> {
        let qea = py
            .allow_threads(|| self.inner.qea_job(job_id, tenant))
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&qea)
            .map_err(|_| QrtInternal::new_err("QEA serialization failed"))?;
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (limit=100))]
    fn jobs<'py>(&self, py: Python<'py>, limit: usize) -> PyResult<Bound<'py, PyList>> {
        let jobs = py
            .allow_threads(|| self.inner.list_jobs(limit))
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&jobs)
            .map_err(|_| QrtInternal::new_err("job serialization failed"))?;
        json_to_list(py, &value)
    }

    fn cancel(&self, py: Python<'_>, job_id: &str) -> PyResult<String> {
        py.allow_threads(|| self.inner.cancel_job(job_id))
            .map(|state| state.as_str().to_string())
            .map_err(to_py_err)
    }

    fn version<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let value = serde_json::json!({
            "schema": "qrt-version/1",
            "api_version": "1.0.0",
            "runtime_version": qrt_core::RUNTIME_VERSION,
            "ir_version": qrt_core::IR_VERSION,
            "cli_envelope_schema": "qrt-cli/1",
            "http_envelope_schema": "qrt-server/1",
            "feature_schema": "qrt-features/1",
        });
        json_to_dict(py, &value)
    }

    #[pyo3(signature = (provider=None, config_path=None))]
    fn provider_doctor(
        &self,
        py: Python<'_>,
        provider: Option<&str>,
        config_path: Option<&str>,
    ) -> PyResult<PyObject> {
        let statuses = py
            .allow_threads(|| {
                qrt_engine::providers::provider_statuses(config_path.map(std::path::Path::new))
            })
            .map_err(to_py_err)?;
        let value = if let Some(id) = provider {
            let status = statuses
                .iter()
                .find(|status| status.id == id)
                .ok_or_else(|| {
                    QrtInvalidInput::new_err(
                        "unknown provider; expected 'ibm-quantum' or 'aws-braket'",
                    )
                })?;
            serde_json::to_value(status)
                .map_err(|_| QrtInternal::new_err("serialization failed"))?
        } else {
            serde_json::to_value(&statuses)
                .map_err(|_| QrtInternal::new_err("serialization failed"))?
        };
        json_to_py(py, &value)
    }

    #[pyo3(signature = (qasm, provider, fixture, config_path=None, shots=1024, seed=0, max_cost_usd="0"))]
    fn provider_plan(
        &self,
        py: Python<'_>,
        qasm: &str,
        provider: &str,
        fixture: &str,
        config_path: Option<&str>,
        shots: u64,
        seed: u64,
        max_cost_usd: &str,
    ) -> PyResult<PyObject> {
        let circuit =
            qrt_core::qasm::parse_qasm_with_limits(qasm, &Limits::default()).map_err(to_py_err)?;
        let cap = parse_micros(max_cost_usd)?;
        let fixture = std::path::PathBuf::from(fixture);
        let config = config_path.map(std::path::PathBuf::from);
        let provider = provider.to_string();
        let value = py
            .allow_threads(|| {
                let config_path = qrt_engine::providers::resolve_config_path(config.as_deref())?
                    .ok_or_else(|| {
                        RuntimeError::backend_unavailable(
                            "provider configuration is missing; create .qrt/providers.json",
                        )
                        .with_detail("provider_code", "NOT_CONFIGURED")
                    })?;
                let options = qrt_engine::providers::ProviderRunOptions {
                    fixture: Some(fixture),
                    max_cost_microusd: Some(cap),
                    allow_unknown_cost: true,
                    max_quote_age_seconds: None,
                };
                qrt_engine::providers::plan_provider(
                    &config_path,
                    &provider,
                    &circuit,
                    shots,
                    seed,
                    &options,
                )
            })
            .map_err(to_py_err)?;
        json_to_py(py, &value)
    }

    #[pyo3(signature = (qasm, provider, fixture, config_path=None, shots=1024, seed=0, max_cost_usd="0"))]
    fn provider_run_offline(
        &self,
        py: Python<'_>,
        qasm: &str,
        provider: &str,
        fixture: &str,
        config_path: Option<&str>,
        shots: u64,
        seed: u64,
        max_cost_usd: &str,
    ) -> PyResult<PyObject> {
        let circuit =
            qrt_core::qasm::parse_qasm_with_limits(qasm, &Limits::default()).map_err(to_py_err)?;
        let cap = parse_micros(max_cost_usd)?;
        let fixture = std::path::PathBuf::from(fixture);
        let config = config_path.map(std::path::PathBuf::from);
        let provider = provider.to_string();
        let value = py
            .allow_threads(|| {
                let config_path = qrt_engine::providers::resolve_config_path(config.as_deref())?
                    .ok_or_else(|| {
                        RuntimeError::backend_unavailable(
                            "provider configuration is missing; create .qrt/providers.json",
                        )
                        .with_detail("provider_code", "NOT_CONFIGURED")
                    })?;
                let options = qrt_engine::providers::ProviderRunOptions {
                    fixture: Some(fixture),
                    max_cost_microusd: Some(cap),
                    allow_unknown_cost: true,
                    max_quote_age_seconds: None,
                };
                let run = qrt_engine::providers::run_offline_provider(
                    &config_path,
                    &provider,
                    &circuit,
                    shots,
                    seed,
                    &options,
                )?;
                Ok::<serde_json::Value, RuntimeError>(serde_json::json!({
                    "provider": run.provider,
                    "device": run.device,
                    "device_kind": run.device_kind,
                    "offline_result": run.data,
                    "outcome": run.outcome
                }))
            })
            .map_err(to_py_err)?;
        json_to_py(py, &value)
    }

    fn provider_reconcile(&self, py: Python<'_>, job_id: &str) -> PyResult<PyObject> {
        let value = py
            .allow_threads(|| self.inner.reconcile_job(job_id))
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&value)
            .map_err(|_| QrtInternal::new_err("serialization failed"))?;
        json_to_py(py, &value)
    }

    fn provider_result(&self, py: Python<'_>, job_id: &str) -> PyResult<PyObject> {
        let value = py
            .allow_threads(|| {
                let report = self.inner.reconcile_job(job_id)?;
                let record = self.inner.get_job(job_id)?;
                Ok::<serde_json::Value, RuntimeError>(serde_json::json!({
                    "reconcile": report,
                    "job": record,
                }))
            })
            .map_err(to_py_err)?;
        json_to_py(py, &value)
    }

    fn provider_cancel(&self, py: Python<'_>, job_id: &str) -> PyResult<PyObject> {
        let value = py
            .allow_threads(|| self.inner.cancel_provider_job(job_id))
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&value)
            .map_err(|_| QrtInternal::new_err("serialization failed"))?;
        json_to_py(py, &value)
    }

    fn provider_attempt(&self, py: Python<'_>, job_id: &str) -> PyResult<PyObject> {
        let value = py
            .allow_threads(|| self.inner.provider_attempt(job_id))
            .map_err(to_py_err)?;
        let value = serde_json::to_value(&value)
            .map_err(|_| QrtInternal::new_err("serialization failed"))?;
        json_to_py(py, &value)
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
