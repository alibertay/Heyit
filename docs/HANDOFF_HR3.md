# HR3 Handoff

Status: **HEYIT_PRE_LIVE_READY**.

Generated (UTC): 2026-12-03T08:45:18Z

## Scope

This is a local, offline engineering certification. No live IBM Quantum or AWS
Braket call, QPU, credential, paid job, cloud write or publication was used.
Q19/Q20 remain `LIVE_EXEMPT / NOT_RUN_NO_AUTHORIZATION`.

## Evidence

- HR3 ledger: `harness/tasks_hr3.json` (24/24 DONE when sealed).
- Inherited crosswalk: `harness/inherited_crosswalk_hr3.json` (187 mandatory + 2 live-exempt).
- Final report: `docs/reports/HR3_CERTIFICATION.md`.
- Machine-readable seal: `artifacts/reports/hr3_final.json`.
- Mode matrix: `artifacts/reports/hr3_mode_matrix.json`.
- Evidence index: `artifacts/reports/hr3_evidence_index.json`.
- Findings closure: `artifacts/reports/hr3_findings_closure.json`.
- Live runbook: `docs/reports/hr3_live_handoff.md`.

## Final gates observed

- Source tree SHA-256: `7d91b37968cb44dd5fad2b2cdb8b1e48beb7520019412b6bd50dba7777bbbba8`.
- Git HEAD: `97805c663f9486b7d0cbfa73179c23ec2dc7e4e3` (dirty state recorded, not committed).
- HR319 oracle, HR320 coverage, HR321 benchmark, HR322 security/clean-room,
  HR323 review and the `hr3-release` profile: see `hr3_final.json`.
- Exactly Q19/Q20 are exempt; no other mandatory row is live-exempt.

## Exact reproduction

```powershell
python harness/run.py validate-ledger --ledger hr3
python harness/run.py verify --profile hr3-release
python tests/hr3/hr324_certify.py --refresh
python harness/run.py report --ledger hr3
```

CUDA-Q requires the documented local WSL2 bridge:
`QRT_CUDAQ_WSL_DISTRO` and `QRT_CUDAQ_WSL_PYTHON`. Without it, the optional
lane fails closed and is not counted as a pass.

## Next owner action

Run the separate authenticated live experiments described in
`docs/reports/hr3_live_handoff.md`. Distribution/publication remains a later
owner stage.
