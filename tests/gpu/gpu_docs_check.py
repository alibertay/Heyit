#!/usr/bin/env python3
"""G16 documentation/install acceptance for the actual GPU bridge."""
from pathlib import Path
ROOT = Path(__file__).resolve().parent.parent.parent
docs = ROOT / "docs" / "reports" / "GPU.md"
assert docs.exists() and docs.stat().st_size > 800
text = docs.read_text(encoding="utf-8")
for token in ("RTX 4060", "CuPy", "local-gpu-statevector", "parity", "no CPU fallback", "cancellation"):
    assert token.lower() in text.lower(), f"GPU docs missing {token}"
for path in ("python/qrt_gpu/gpu_worker.py", "tests/gpu/gpu_probe.py", "tests/gpu/gpu_parity.py", "requirements-tools.lock"):
    assert (ROOT / path).exists(), f"missing GPU artifact {path}"
print('{"ok": true, "checks": ["gpu-docs", "gpu-worker", "gpu-tests", "pinned-tools"]}')
