# HR3 Certification

Generated (UTC): 2026-12-03T08:45:18Z

**Terminal status: `HEYIT_PRE_LIVE_READY`**

## Statement

This certifies the local engineering completion of the HR3 contract on the
recorded source fingerprint. It does **not** certify a live QPU, provider
billing, physical WAN deployment, general production security certification or
public release. Q19/Q20 are the only live-exempt rows.

## Frozen source

- Git HEAD: `97805c663f9486b7d0cbfa73179c23ec2dc7e4e3`
- Dirty working tree: `True`
- Source tree SHA-256: `7d91b37968cb44dd5fad2b2cdb8b1e48beb7520019412b6bd50dba7777bbbba8`
- Frozen before/after final gates: `7d91b37968cb44dd5fad2b2cdb8b1e48beb7520019412b6bd50dba7777bbbba8` / `7d91b37968cb44dd5fad2b2cdb8b1e48beb7520019412b6bd50dba7777bbbba8`

## Gates

| Gate | Result |
|---|---|
| HR3 tasks DONE | 24/24 |
| Inherited mandatory rows with current evidence | 187/187 |
| Live-exempt rows | 2/2 (Q19/Q20) |
| HR319 independent oracle | True |
| HR320 preregistered coverage | True |
| HR321 integrated benchmark | True |
| HR322 fault/security/clean-room | True |
| HR323 review/reconciliation | True |
| `hr3-release` profile | True |
| F01-F12 evidence complete | True |

## T01-T30 acceptance rows

T01-T18 and T19-T24 are covered by the HR3 optimizer/admission/materialize,
science, lifecycle, provider-offline, public and lifecycle evidence. T25-T30
are covered by HR319-HR324. The machine-readable mapping and exact commands are
in `artifacts/reports/hr3_final.json` and `artifacts/reports/hr3_evidence_index.json`.

## Inherited reconciliation

- HR2: 40 rows (fresh HR2 task checks or cross-cutting fresh gates).
- SR: 58 rows mapped through their declared HR2 source tasks.
- HR1: 30 rows (fresh HR1 command checks + release profiles).
- v2: 59 rows (fresh v2 command checks + release profiles).
- Q19/Q20: 2 live-exempt rows, not counted.

## Scientific honesty

- Fixed-N parity uses `sqrt(2*log(2/alpha)/n)`; indicator uses
  `sqrt(log(2/alpha)/(2*n))`.
- Weighted Pauli coefficients are not forced into `[-1,1]`.
- Adaptive looks use the p-series alpha-spending schedule.
- Redundant agreement requires the whole difference interval inside the
  tolerance; failure to reject is not equivalence.
- Unknown hardware bias remains unknown; no fidelity is inferred from Bell counts.
- CUDA-Q/Aer/GPU results are local simulation, not hardware measurements.

## Known limitations

- Local/offline engineering certification only; no live QPU, provider, invoice or physical WAN claim.
- CUDA-Q, Aer and RTX GPU results are local simulation, not hardware measurements.
- TLS is separate loopback OS processes, not a multi-host deployment.
- The adaptive graph selects future preplanned chains; it does not synthesize arbitrary new DAG nodes at runtime.
- Typed classical callbacks are refused by the graph path; supported VQE/QAOA/sweep execution remains in the bounded adaptive workflow module.
- Public distribution, package publication and branding are outside HR3.
