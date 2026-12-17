# Statement of AI Use & Engineering Rigor

CPit was built using **AI-assisted, agentic software engineering workflows**—and we are intentionally transparent about that.

Because "AI-generated" is often conflated with unreviewed, brittle "AI slop," this document explains **who directed this project**, **how AI was used**, and **the mechanical guardrails that verify every line of code**.

---

## Author Background

CPit is designed, directed, and maintained by **Tyler Kilburn** ([GitHub](https://github.com/tkilb) · [LinkedIn](https://www.linkedin.com/in/tyler-k-71a45132)):

- **Solution Architect** with **15+ years of professional software engineering experience** (B.S. in Computer Science, 2011), spanning Linux systems, Go, Java, JavaScript/Node.js, database engineering (SQL Server, PostgreSQL, MongoDB, DynamoDB), cloud infrastructure, frontend platform architecture, accessibility, performance tooling, and testing infrastructure.
- **2+ years of applying AI-assisted development in professional software engineering**, with a focus on pairing agentic speed with strict architectural boundaries, code safety, and automated verification.
- **2+ years of daily Linux sim-rig experience** (including hand-writing [molten-driver](https://github.com/tkilb/molten-driver) to bridge MoltenGamepad with Steam) that directly informed CPit's design, virtual device strategy, and workflow ergonomics.

---

## How AI Is Used in This Repository

AI agents are used here the same way senior engineers use compilers, linters, and junior/pair contributors: **as an implementation and auditing force multiplier operating inside strict, human-owned boundaries—never as an unreviewed autopilot.**

Specifically:

- **Human-owned architecture & product direction**: Requirements ([reqs.md](../../reqs.md)), the Two-World Architecture ([docs/tech/architecture.md](architecture.md)), virtual device specs, YAML ergonomics, and the strictly generic core boundary are all human-specified and reviewed.
- **Repo-enforced guardrails**: Every AI session is governed by [AGENTS.md](../../AGENTS.md), which codifies non-negotiable invariants (zero hot-path allocations, zero hot-path locks, static dispatch, no `/dev/input` permission hacks, no stuck outputs, fail-safe hot-reload, zero game-specific logic in Rust).
- **Scoped, auditable commits**: Work is executed one phase at a time with Conventional Commits and full verification before every commit.

---

## Mechanical Proof Over Trust

Good software engineering should be **verifiable by anyone cloning the repo**, regardless of what tools wrote the code. You don't need to take my word for CPit's quality—every core claim is mechanically checked:

| Engineering Claim                           | Mechanical Verification                                                                                                                                                                              |
| :------------------------------------------ | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Zero heap allocations on the input hot path | Custom counting `GlobalAlloc` test in [tests/hot_path_zero_alloc.rs](../../tests/hot_path_zero_alloc.rs)                                                                                             |
| Sub-microsecond dispatch (~12–52 ns)        | Reproducible `criterion` suite in [benches/hot_path.rs](../../benches/hot_path.rs)                                                                                                                   |
| Zero warnings, consistent formatting        | `./scripts/verify.sh` (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`)                                                                                                             |
| Safe `unsafe` code                          | Crate-wide `unsafe_code = "deny"` in `Cargo.toml`; Miri runs in CI on the lock-free `SpscRing` and `InlineStr`                                                                                       |
| Deterministic daemon & race testing         | Narrow I/O traits (`src/io/traits.rs`) driving fake-I/O lifecycle, FF, telemetry, companion IPC, and `flock`/IPC concurrency tests                                                                   |
| Supply-chain hygiene                        | Committed `Cargo.lock` + `cargo audit` in [.github/workflows/ci.yml](../../.github/workflows/ci.yml)                                                                                                 |
| Honest defect discovery & closure           | Public [Software Hygiene Audit & Remediation Plan](audit-remediation.md)—all 16 findings documented and closed with regression tests in [tests/audit_resilience.rs](../../tests/audit_resilience.rs) |

If you spot a bug, edge case, or architectural flaw, please open an issue or PR. The bar here is the same as any serious Linux systems project: **reproducible tests, clear invariants, and zero hand-waving.**
