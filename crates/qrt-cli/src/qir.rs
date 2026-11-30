//! Optional QIR import bridge. Parsing/verification is performed by the pinned
//! PyQIR toolchain in a separate process; LLVM IR is never executed or JITed.

use std::path::{Path, PathBuf};
use std::process::Command;

use qrt_core::{Result, RuntimeError};

fn tools_python() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("QRT_QIR_PYTHON") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    if let Some(value) = std::env::var_os("QRT_TOOLS_PYTHON") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    let candidate = if cfg!(windows) {
        Path::new(".venv-tools").join("Scripts").join("python.exe")
    } else {
        Path::new(".venv-tools").join("bin").join("python")
    };
    candidate.exists().then_some(candidate)
}

fn importer_script() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("QRT_QIR_IMPORTER") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    [
        PathBuf::from("python/qrt_qir/qir_import.py"),
        PathBuf::from("../python/qrt_qir/qir_import.py"),
        PathBuf::from("../../python/qrt_qir/qir_import.py"),
    ]
    .into_iter()
    .find(|candidate| candidate.exists())
}

/// True when both the pinned Python tool environment and importer script are
/// discoverable. This performs no subprocess or network call.
pub fn importer_available() -> bool {
    tools_python().is_some() && importer_script().is_some()
}

/// Convert QIR `.ll`/`.bc` into the supported QASM subset through the pinned
/// PyQIR bridge. QIR remains untrusted data: no code execution or JIT occurs.
pub fn import_qir_to_qasm(input: &str, max_output_bytes: usize) -> Result<String> {
    let path = Path::new(input);
    if !path.exists() {
        return Err(RuntimeError::invalid(format!(
            "QIR file not found: {input}"
        )));
    }
    let metadata = std::fs::metadata(path)?;
    if metadata.len() > 16 * 1024 * 1024 {
        return Err(RuntimeError::budget(
            "QIR file exceeds the 16 MiB input limit",
        ));
    }
    let python = tools_python().ok_or_else(|| {
        RuntimeError::unsupported(
            "QIR import requires the pinned Python tool environment; set QRT_QIR_PYTHON or install the optional tools",
        )
    })?;
    let script = importer_script().ok_or_else(|| {
        RuntimeError::unsupported("QIR importer script python/qrt_qir/qir_import.py was not found")
    })?;
    let output = Command::new(&python)
        .arg(&script)
        .arg("--input")
        .arg(path)
        .arg("--format")
        .arg("qasm")
        .current_dir(".")
        .output()
        .map_err(|e| RuntimeError::io(format!("failed to start QIR importer: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let message = if let Ok(value) = serde_json::from_str::<serde_json::Value>(&stdout) {
            value
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("QIR import failed")
                .to_string()
        } else if !stderr.trim().is_empty() {
            stderr.trim().chars().take(800).collect()
        } else {
            "QIR import failed".to_string()
        };
        let kind = if message.to_ascii_lowercase().contains("unsupported")
            || message.to_ascii_lowercase().contains("dynamic")
            || message.to_ascii_lowercase().contains("control-flow")
        {
            RuntimeError::unsupported(message)
        } else {
            RuntimeError::invalid(message)
        };
        return Err(kind);
    }
    if output.stdout.len() > max_output_bytes {
        return Err(RuntimeError::budget(
            "QIR importer output exceeds the configured source limit",
        ));
    }
    let qasm = String::from_utf8(output.stdout)
        .map_err(|_| RuntimeError::invalid("QIR importer produced non-UTF-8 output"))?;
    if !qasm.contains("OPENQASM") {
        return Err(RuntimeError::internal(
            "QIR importer produced no OpenQASM output",
        ));
    }
    Ok(qasm)
}
