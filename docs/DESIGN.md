# pytest-rs Design

## Goal

**Make pytest fast.** pytest-rs is a drop-in compatible re-implementation of pytest in Rust:
existing pytest test suites (`@pytest.fixture`, `conftest.py`, `pytest.mark.*`, `pytest.ini` /
`pyproject.toml`) run unchanged, but the runner — startup, collection, assertion rewriting,
coverage measurement, fixture orchestration, reporting — is Rust.

Test bodies themselves execute on CPython (via pyo3): the wheel ships the runner as an extension
module (`pytest_rs._engine`) that the user's own `python` loads (`pytest-rs` is a console script
for `python -m pytest_rs`), so tests run at that interpreter's speed — on Linux a binary embedding
a shared libpython ran Python code 10–40% slower than the statically linked `python` uv and most
distributions ship (#148). `pytest-rs-bin`, which embeds libpython, remains the development
binary the conformance runner drives by default. This is a hard floor: arbitrary
Python code with C extensions cannot run on anything else (RustPython is slower than CPython and
incompatible with C extensions). Throughput beyond single-core CPython comes from
**multi-process parallel execution** (pytest-xdist equivalent), implemented with a Rust
orchestrator. **Default is 1 process**; parallelism is opt-in via `-n N`.

Where the speed comes from:

| pytest cost | pytest-rs |
|---|---|
| Startup (importing pytest + plugins, hundreds of ms) | Rust binary, minimal Python shim |
| Collection (walk → import → introspect) | Rust dir walk + AST pre-scan filter (ruff parser) before import |
| Assertion rewriting (Python AST transform) | Rust AST transform, CPython only does `compile()` |
| coverage.py trace overhead (2–5x slowdown) | Native `sys.monitoring` callbacks in Rust with `DISABLE` dedup |
| Per-test orchestration (fixtures, reports) | Rust |
| xdist worker management (Python, heavy) | Rust process workers, cheap IPC |

## Decisions (fixed)

- **Drop-in pytest compatibility** is the target, not a new convention. The old `fix_` prefix POC is discarded.
- **Plugins are Rust crates** implementing a pluggy-like `Plugin` trait, compiled in via feature flags. Bundled: asyncio, anyio, mock, cov, split, benchmark. Third-party plugins (e.g. a future pytest-aiohttp) slot in the same way.
- **Coverage is Rust-native** via `sys.monitoring` (PEP 669, Python 3.12+) — coverage.py is not used.
- **Parser**: `ruff_python_parser` / `ruff_python_ast` (git-pinned; unpublished on crates.io). `rustpython-parser` is dropped.
- **pyo3**: latest. Workspace pins exactly one version; plugin crates use it via `pytest_rs_core::pyo3` re-export.
- **Multi-process parallelism prioritized** over free-threaded CPython / subinterpreters. Default 1 process.

## Architecture

### Crate layout

```
crates/
  pytest-rs-core/        # engine: config, collection, fixtures, runner, report,
                         #   hook traits + PluginManager, pyo3 boundary, embedded pytest shim
  pytest-rs-asyncio/     # event-loop lifecycle, async test/fixture execution (LoopRunner trait)
  pytest-rs-anyio/       # anyio-marked tests/fixtures via the installed anyio's TestRunner
  pytest-rs-mock/        # `mocker` fixture (embedded Python shim wrapping unittest.mock)
  pytest-rs-cov/         # sys.monitoring native coverage, term/xml/lcov reports
  pytest-rs-split/       # --splits/--group, .test_durations
  pytest-rs-benchmark/   # `benchmark` fixture (#[pyclass]), calibration + stats
  pytest-rs/             # run()/exit(): feature-gated plugin assembly; `pytest-rs-bin` (dev binary)
  pytest-rs-py/          # `pytest_rs._engine` extension module the wheel ships (`python -m pytest_rs`)
```

### Core engine (`pytest-rs-core`)

```
src/
  config.rs    # pytest.ini / pyproject / setup.cfg + CLI (clap behind an OptionParser facade)
  collect.rs   # collection: dir walk, AST pre-scan filter (ruff), node IDs, TestItem list
  fixture.rs   # FixtureDef registry, dependency resolution, scope cache, finalizer stack
  request.rs   # FixtureRequest
  engine/      # Engine driver: run/run_session, collection orchestration (collect.rs),
               #   -k/-m selection, in-process nested runs (inprocess.rs), terminal
               #   rendering (terminal.rs), collector-tree collectstart/collectreport (hooks.rs)
  runner/      # setup/call/teardown protocol -> TestReport (item, marks, teardown, protocol)
  report.rs    # TestReport / CollectReport model, exit codes 0-5
  python/      # the ONLY modules allowed to touch Python<'py>/Bound: interp bootstrap,
               #   shim loader, collection, fixtures, reporter, proxies, services, tracebacks
  hooks.rs     # Plugin trait, HookContext, PluginManager
  dist.rs      # work distribution over -n workers (--dist modes, work-stealing queue)
  worker.rs    # hidden --worker mode (fork/spawn)
  ipc.rs       # newline-delimited JSON IPC between controller and workers
  cache.rs     # --lf/--ff lastfailed persistence
  session.rs   # Session state (items, collect errors, shouldstop/shouldfail)
  tw.rs        # terminal writer (color, width)
py/            # embedded `pytest` + `_pytest` Python shim packages (build.rs embeds them at
               #   compile time; extracted at startup into the private per-user dir
               #   (`user_dir.rs`) and put on sys.path)
```

(Marker model and the `-k`/`-m` evaluator live partly in the shim — `pytest._marks`,
`pytest._expression` — and partly in `engine/selection.rs`; assertion rewriting is a
Python meta-path transform in the shim's `pytest/_rewrite.py`, not a Rust module.)

Key structural rules:

1. **`'py` never escapes the `python/` boundary or a hook call.** Engine structs and plugin
   fields store GIL-independent `Py<PyAny>` handles, re-bound per GIL session. (The POC's
   `Executer<'a>` lifetime-threading does not scale.)
2. **The `pytest` module is ours.** Tests do `import pytest`, so the binary embeds a pure-Python
   shim package extracted into the private per-user dir (`user_dir.rs`: `$XDG_RUNTIME_DIR/pytest-rs`
   when that is an existing directory of this user nobody else can write, else
   `<tmp>/pytest-rs-<uid>`; mode 0700 and owner checked, in a parent owned by this user or root that
   others can't write or is sticky; decided once per process) and put on `sys.path`, backed by a `#[pymodule]` native
   module (`append_to_inittab!`). Decorators **record metadata** (attach marker attributes
   exactly like real pytest); the Rust engine introspects after import. Names are never trusted.
3. **Import-based collection.** AST pre-scan is only a "should we import this file" fast path,
   never the source of truth (decorators are runtime constructs).
4. **Assertion rewriting**: meta_path finder (`pytest/_rewrite.py` in the shim) intercepts
   test-module loads and rewrites `assert` statements on the CPython ast
   (`ast.NodeTransformer` + `copy_location`, a simplified port of pytest's AssertionRewriter),
   then `compile()`s — line numbers stay exact. Rewriting happens once per module at import;
   a Rust (ruff) transform was considered but source-text regeneration loses location fidelity,
   so it stays a possible later optimization only if profiling shows import-time rewrite cost.
5. **Fixture engine** ports pytest's `SetupState` model: scope keys
   (function/class/module/package/session), autouse ordering, LIFO finalizer stack, fixture
   params expanding items at collection time. This is the hardest correctness area — golden-test
   teardown order against real pytest.

### Hook / plugin system

- **One `Plugin` trait**, dyn-compatible, default no-op method per hook, `Vec<Box<dyn Plugin>>`.
- Hooks take `&mut HookContext<'py, '_>` bundling `Python<'py>`, `&mut Session`, `&Config`.
- **firstresult** hooks return `PyResult<Option<T>>`; the manager stops at the first `Some`.
  The core owns the actual test call (`pytest_pyfunc_call` firstresult; asyncio claims async
  items). Same for `pytest_fixture_setup`.
- **hookwrapper** semantics for *python* hooks landed with pytest-timeout support:
  `pytest_runtest_protocol` (around the whole item) and `pytest_runtest_call` (around the
  call phase) generator hookimpls run pluggy-style — pre-yield part before the phase,
  post-yield after, LIFO unwind. Other py hook names still drive generators to completion
  in place. Native (Rust) plugins haven't needed wrapper semantics: benchmark times inside
  its fixture and split reads `TestReport.duration`.
- **pluggy-lite shim pluginmanager** (`pytest._pluginmanager`): autoloaded plugin modules and
  conftests register into it; `config.pluginmanager.hook.<name>(**kw)` dispatches custom
  hooks (kwarg-filtered, LIFO, `firstresult` honored via `pytest_addhooks` +
  `add_hookspecs`). `pytest_addoption(parser)` fires against a parser shim
  (`pytest._parser`) that records option/ini specs: `config.getoption()/getini()` fall back
  to plugin-declared defaults (typed, e.g. bool inis), and unknown `--flag[=value]` CLI
  tokens deferred at clap time resolve against those specs after plugin load (unregistered
  leftovers usage-error, pytest parity). `config.stash` (`pytest.Stash/StashKey`),
  `node.config`, `item.session.config/shouldfail`, `pytest_report_header`, and `--markers`
  round out the plugin-facing surface (pytest-timeout runs fully: signal + thread methods,
  marker/ini/CLI config, session timeout, custom-hook overrides from conftest).
- **Terminal-reporter replacement** (pytest-sugar/pytest-pretty): a default
  `TerminalReporter` (trimmed port of upstream's, `_pytest.terminal`) registers as the
  `terminalreporter` plugin before python `pytest_configure` fires. A plugin that
  unregisters it and registers its own subclass flips the engine into *delegated mode*
  (`Config::reporter_delegated`): every native terminal print is suppressed (the
  `no_terminal()` gate) and `pytest._reporter` drives the replacement object through the
  hook calls upstream pluggy would make — `pytest_sessionstart` (it owns the header; the
  native header only prints when output stays native), `pytest_collection_finish`
  ("collected N items"), `pytest_deselected`, `pytest_runtest_logstart/logreport/logfinish`
  per item (after conftest impls, pluggy LIFO), `pytest_collectreport` for collection
  errors, and the end-of-run summary sequence (`summary_errors → summary_failures →
  warnings → passes → other plugins' pytest_terminal_summary → short_test_summary →
  summary_stats`, upstream's sessionfinish-wrapper order). The report proxy's string
  longrepr grows upstream's `.reprcrash`/`.chain` surface so crash-message suffixes and
  pretty's failure table work. Native runs pay nothing: the default reporter is inert and
  the engine renders in Rust. `-n` runs feed the controller-side reporter in arrival order
  (xdist behavior); forked workers drop the inherited replacement (stdout is the IPC pipe).
  pytest-pretty's output is byte-identical to real pytest 9.2.0 on the mixed-outcome demo;
  sugar needs a tty (or `--force-sugar`), upstream behavior. Not delegated: --collect-only
  trees and --cache-show stay native.
- **`pytest_collection_preexpand`** (pytest-rs-specific hook): runs after collection but
  before parametrized-fixture expansion, so plugins can inject closure-affecting marks —
  anyio's usefixtures("anyio_backend") injection lands here, making the backend a normal
  outermost fixture-param axis exactly like upstream's makeitem-time injection.
- **Plugin-provided fixtures** two ways:
  - *PySource*: the plugin ships an embedded Python package written into the per-run shim dir
    and registered via `python::register_plugin_fixtures` — mock's `pytest_mock` package.
    Writing real files (not `PyModule::from_code`) keeps normal import machinery working
    (`pytest_mock._util` submodule imports) and lets the assertion rewriter process the shim
    (`pytest.register_assert_rewrite("pytest_mock")`, like pytest rewrites entry-point plugins).
  - *Native*: the plugin registers a raising stub `@pytest.fixture` for name resolution and
    claims the actual setup in `pytest_fixture_setup` — benchmark's `#[pyclass]` fixture.
- **Registration**: explicit feature-gated assembly in the binary (`#[cfg(feature = "...")]`),
  not `inventory`; plugins run in registration order (`depends_on()`/`Order` topo-sort is
  deferred until ordering actually matters). At runtime `-p no:NAME` (also `no:pytest_NAME`)
  drops a bundled plugin before the engine starts, matching pytest semantics.
- **Inter-plugin coupling** only via `depends_on()` ordering + `Session::stash`
  (`HashMap<TypeId, Box<dyn Any>>` + well-known string keys, e.g. `"asyncio.event_loop"`).
  Never crate-to-crate Rust deps between plugins. This is how pytest-aiohttp plugs in later.
- **Entry-point autoload** (pytest's setuptools plugin loading): installed `pytest11` entry
  points import under the shim and register their module-level fixtures and `pytest_*`
  hooks — pure fixture-provider plugins (Faker, requests-mock, respx, time-machine,
  pytest-aiohttp) work as-is. Distributions pytest-rs bundles natively (pytest-asyncio,
  -mock, -cov, -split, -benchmark, -xdist) are skipped: their upstream modules target real
  pytest internals. anyio is deliberately *not* skipped: its plugin module's fixtures
  (anyio_backend & friends) register through autoload, while the hooks pytest-rs cannot
  emulate from Python live in the native anyio crate. `PYTEST_DISABLE_PLUGIN_AUTOLOAD` and `-p no:NAME` (entry-point or
  module name) opt out. A plugin that fails to load ends the run, as in pytest 9.2: one
  that cannot be found is a `UsageError`, one raising while it imports a
  `PluginImportFailure`; warnings raised while plugins import are re-issued as config-time
  warnings, and a plugin that skips itself gives `PytestConfigWarning: skipped plugin`.
  Loaded in the controller before conftests and mirrored in spawned workers (forked workers
  inherit). Autoloaded modules also register into the shim pluginmanager, so plugins
  shipping their own hookspecs (pytest-timeout's `pytest_timeout_set_timer`) dispatch and
  are overridable from conftests.

### Multi-process execution (`-n N`, default 1)

- `-n 0`/absent: everything in-process (no worker overhead at all). `-n auto`/`-n logical`
  resolve like upstream xdist: `PYTEST_XDIST_AUTO_NUM_WORKERS` env override, then conftest
  `pytest_xdist_auto_num_workers` hooks (firstresult), then psutil if installed (the
  `pytest-xdist[psutil]` extra — physical cores for auto, logical for logical), then
  sched_getaffinity/cpu_count. `--maxprocesses` caps auto/logical only. The
  `[setproctitle]` extra also works: workers retitle per item ("[pytest-xdist running]
  nodeid" / idle), import-probed like upstream — extras need no special wiring, they are
  plain installed packages the embedded interpreter feature-detects the same way xdist does.
- `-n N`: the controller's collection pipeline (`Engine::collect`) splits into
  `collect_pre_configure` (interpreter boot, `-p`/entry-point plugin imports, every reachable
  conftest import, `pytest_addoption`/`apply_plugin_cli_args`/`pytest_load_initial_conftests` —
  no `pytest_configure` yet) and `collect_configure_onward` (`pytest_configure` onward, then,
  non-dist only, module collection). `resolve_numprocesses` is resolved and cached at the tail
  of `collect_pre_configure` (it only reads CLI/ini flags and conftest
  `pytest_xdist_auto_num_workers` hooks — both already available — never `pytest_configure`
  state), which is also where the dist-mode fork checkpoint sits: **default (unix): fork** all
  N workers right here, before any worker thread exists (CPython's/glibc's fork-safety both
  assume a single-threaded parent at fork time) and strictly *before* `pytest_configure` fires
  anywhere. `--rsyncdir` is copied into every `--tx popen//chdir=DIR` here too — before any
  worker (forked or spawned) might try to read it.
  A forked child inherits the warm interpreter, imported plugins/conftests, and the identity
  env vars (`PYTEST_XDIST_WORKER*`, set by the parent right before each `fork()` and restored
  after — visible to `os.register_at_fork` callbacks from the child's first instruction) — but
  crucially, **nothing has fired `pytest_configure` yet for anyone**. The child blocks on its
  stdin for a `ParentMsg::Workerinput` delivery (`node.workerinput`, computed by the parent's
  own `pytest_configure_node` hooks — which can only run once the parent's own
  `pytest_configure` has fired, strictly after the fork point — and sent once `run_dist`
  computes it) before firing its own `pytest_configure`, independently, exactly once — the
  same configure semantics a spawned worker gets, just without redoing the imports. It skips
  re-firing `pytest_addoption`/`apply_plugin_cli_args`/`pytest_load_initial_conftests`
  (`Engine::configure_and_collect`'s `refire_pre_configure_hooks` flag): those already fired,
  correctly, in the parent's shared pre-fork phase, and re-firing them would double-apply any
  non-idempotent hookimpl (confirmed in practice: pytest-django's entry-point-registered
  `pytest_load_initial_conftests` both `addinivalue_line`s marker registrations and calls
  Django setup — re-running it duplicated the marker line and broke per-worker DB naming until
  this was fixed). It then runs its own `precollect_all` + `apply_worker_selection` — per-worker
  collection/modifyitems independence, matching upstream (pytest-split's group slicing,
  pytest-randomly's per-process reseed depend on this) — and reseeds `random`/`numpy.random`
  (fork duplicates PRNG state) and clears inherited collection-time warnings (the parent
  reports those) along the way. `PYTEST_RS_DIST_SPAWN=1`, or non-unix, or a fork failure for a
  given slot, falls back to spawn instead: the same binary in a hidden `--worker` mode (a fresh
  process) that independently mirrors the controller's whole plugin/conftest/configure
  pipeline, then imports every test module up front (xdist's collection phase, so test side
  effects cannot leak into module import time) and applies
  `pytest_collection_modifyitems`/deselection — at the cost of redoing that whole import chain
  per worker. Work distribution over newline-delimited JSON IPC: parent→worker on a clean
  stdin; worker→parent on stdout with a sentinel frame prefix (tests print via Python, so
  worker `sys.stdout` is aliased to stderr and stray fd-1 output passes through unmangled).
  Workers stream `TestReport`s back per phase.
- Dispatch granularity follows `--dist` (xdist parity): per-test for `load`/`worksteal`
  (default), per-module for `loadscope`/`loadfile`/`loadgroup` (each module imported by one
  worker), duplicated per worker for `each`. The queue is work-stealing: idle workers wait on
  a condvar while batches are in flight (a crash may requeue work).
- Crash handling: a dead worker fails its running test (`worker gwN crashed while running …`),
  requeues the rest, and is replaced while `--max-worker-restart`'s budget lasts; an exhausted
  budget aborts undispatched work and banners `xdist: maximum crashed workers reached: N`.
  Crash bookkeeping is atomic under the queue lock, so concurrent crashes resolve
  deterministically: one of them exhausts the budget; crashes landing after the abort are
  silent (their tests count as undispatched, not failed). Replacements always spawn
  (re-forking is unsafe once the owner threads exist), so a replaced worker pays the full
  import cost — fine for the rare crash path.
- Merging: reports stream into the parent in arrival order; plugins serialize per-process
  state through `pytest_worker_dump`/`pytest_worker_load` (cov hits as JSON line sets —
  roaring stayed unnecessary at this scale — benchmark results as stats JSON); worker warnings
  forward into the parent's summary; split durations come from the merged reports for free.
- Session-scoped fixtures are per-worker (same semantics as xdist). The `worker_id` /
  `testrun_uid` fixtures and `PYTEST_XDIST_WORKER*` env vars are provided for compatibility,
  plus an `xdist` import shim (`is_xdist_worker` etc.) and `config.workerinput`.
- Known divergence: under the default (fork), `pytest_addoption`/`apply_plugin_cli_args`/
  `pytest_load_initial_conftests` fire once for the whole run (in the parent's shared
  pre-fork phase) rather than once per worker — deliberate, see the fork section above. A
  hookimpl of one of those three specifically that reads worker identity (rather than
  `pytest_configure`, which does fire independently per forked worker — parity with spawn —
  or a lazy read via the `worker_id` fixture / an env read inside a fixture/test, both
  unaffected either way) would diverge from upstream xdist under fork; run with
  `PYTEST_RS_DIST_SPAWN=1` for such suites.
- Architecture consequence for everything else: collection, execution, and reporting communicate
  through serializable types (node IDs in, `TestReport`s out) — never via shared Python state.

### Bundled plugins (v1 scope)

| Plugin | Mechanism | Hooks (main) |
|---|---|---|
| **asyncio** | `asyncio_mode auto/strict`, loop cache per `loop_scope`, `LoopRunner` trait (asyncio now; trio/uvloop later). Owns running coroutines: async tests via `pytest_pyfunc_call`, async (gen) fixtures via `pytest_fixture_setup` + finalizer driving `__anext__` | pyfunc_call, fixture_setup, collection_modifyitems, sessionfinish |
| **anyio** | `anyio_mode auto/strict` (strict default). The real anyio dist stays entry-point autoloaded (anyio_backend & friends register as plugin fixtures, incl. user conftest overrides); the crate ports only the runner glue from `anyio.pytest_plugin` (lease-counted `get_runner`, backend `TestRunner`s — asyncio, asyncio+uvloop and trio all work). anyio-marked coroutine tests get a usefixtures("anyio_backend") mark injected in `pytest_collection_preexpand` (function-level, so the backend expands as the outermost fixture-param axis with upstream-identical IDs and ordering); a clone-per-backend fallback remains in collection_modifyitems. The backend value reaches hooks via fixture kwargs → callspec → engine fixture cache → raw param. Async (gen) fixtures run per backend (`pytest_fixture_cache_key` suffix); asyncgen fixtures hold their runner lease open setup→teardown, so a module-scoped one shares its loop with the module's tests, like upstream | pyfunc_call, fixture_setup, fixture_cache_key, collection_preexpand, collection_modifyitems |
| **mock** | Adapted upstream pytest-mock shim shipped as a real `pytest_mock` package in the shim dir (assert-rewritten, so `assert_called_*` introspection diffs match pytest). Fixtures: `mocker` + class/module/package/session variants; `stopall` via generator-fixture teardown; assert-method traceback wrapping (`mock_traceback_monkeypatch`) | configure (write package, wrap asserts, register fixtures), sessionfinish (unwrap) |
| **cov** | `sys.monitoring` tool id 1 (COVERAGE_ID), LINE events, Rust `#[pyclass]` callback returning `DISABLE` (each line costs one callback ever). Hits in `HashMap<file, BTreeSet<u32>>` (plain sets; roaring bitmaps proved unnecessary at this scale). Denominator from ruff AST executable-line analysis + `exclude_lines` regexes (.coveragerc / --cov-config / pyproject; default `# pragma: no cover`); observed-but-unanalyzed lines union into the denominator. Reports: term/term-missing (+skip-covered), Cobertura XML, lcov, HTML, JSON, annotate. Branch coverage (`--cov-branch`) landed (jump-target events, Branch/BrPart columns). `--cov-fail-under` forces exit code 1 | configure (start monitoring), sessionfinish (stop, build report, fail_under), terminal_summary |
| **split** | `.test_durations` JSON (nodeid → seconds, legacy list format accepted), `--splits N --group K`, algorithms `duration_based_chunks` (order-preserving) / `least_duration` (LPT greedy), unknown tests get mean duration of the relevant cached set; `--store-durations` aggregates `TestReport.duration` per nodeid | addoption, configure (validation), collection_modifyitems, sessionfinish (store) |
| **benchmark** | `benchmark` fixture: `#[pyclass]` backed by Rust; inner loop is a generated tiny Python `for` driven once per round (one FFI crossing per round, parity with pytest-benchmark numbers); `perf_counter` clock; calibration vs clock resolution, warmup, stats (min/max/mean/stddev/median/iqr/outliers/ops, `benchmark.stats.stats.min` API). `--benchmark-json`, `--benchmark-only/skip/disable`, pedantic mode with upstream call-count/validation parity. Storage (`--benchmark-save`/`-autosave`/`-storage`), `--benchmark-cprofile` (profile table), `--help` group, and the xdist auto-disable warning all reproduced; `--benchmark-compare` announces the matched baseline file but doesn't compute per-stat regressions, and `--benchmark-histogram` writes a stub SVG | addoption, configure, collection_modifyitems, fixture_setup (native claim), report_header, help_group, terminal_summary, sessionfinish (json/save), worker_dump/load |

### Environment variables

All pytest-rs-specific env vars are namespaced `PYTEST_RS_*`. Most are set by
pytest-rs itself to wire up subprocesses/workers and are **not** meant to be
set by users; a small number are knobs users or the conformance harness may
set. (pytest's own `PYTEST_ADDOPTS`, `PYTEST_DEBUG_TEMPROOT`, etc. behave as
upstream and are not listed here.)

**User / harness knobs** (safe to set):

| Var | Effect |
|---|---|
| `PYTEST_RS_DISABLE_PLUGINS` | Comma/space-separated native plugins to disable, matched like `-p no:NAME` (bare or `pytest_`/`pytest-` prefixed). Unlike `-p no:`, it survives into nested `pytester` subprocess runs (which strip `PYTEST_ADDOPTS` and don't inherit the outer CLI's args), so it's how the conformance harness isolates an always-on native plugin out of an unrelated suite. |
| `PYTEST_RS_INLINE_INPROCESS` | Make `pytester`'s `runpytest`/`inline_run` execute in-process instead of spawning a subprocess. Used in conformance runs where the subprocess path masks failures. |
| `PYTEST_RS_DIST_SPAWN` | Opt `-n` workers back into spawn-per-worker (a fresh process each) instead of the default fork-based workers (unix only); see the fork section and its known-divergence bullet under "Multi-process execution". |

**Internal plumbing** (set by pytest-rs; do not set by hand):

| Var | Role |
|---|---|
| `PYTEST_RS_EXE` | One executable that starts the runner, for `pytester`'s subprocess runs and `pytest.main()` (`runner_exe.rs`). `pytest-rs-bin` itself; under a python host, a `#!<python>` launcher script in a private per-user directory (`$XDG_RUNTIME_DIR/pytest-rs` or `<tmp>/pytest-rs-<uid>`). Spawned `-n` workers and `--looponfail` reruns start `<python> -m pytest_rs` directly. |
| `PYTEST_RS_WORKERINPUT` | JSON `workerinput` handed to an `-n` worker (worker id, testrun uid, conftest-populated `configure_node` data). |
| `PYTEST_RS_HOOK_RELAY` / `PYTEST_RS_LOG_RELAY` | File paths a nested subprocess run writes recorded hook events (JSON) / captured log records (pickle) to, for the parent's `pytester` `HookRecorder` / `caplog` machinery to read back. |
| `PYTEST_RS_FORWARDED_FILTERS` | Newline-separated warning filters forwarded from controller to child so captured warnings match. |
| `PYTEST_RS_COV_*` (`CHILD`, `ACTIVE`, `PATHS`, `OUT`, `SOURCES`, `BRANCH`, `ROOT`, `SIGTERM`, `TOOL_ID`) | Coverage child-process wiring: tells a spawned/forked process to start `sys.monitoring` coverage and where/how to dump its hits for the parent to merge. |

## Status

The initial build-out (foundations, drop-in single-process runs, assertion rewriting, the full
fixture engine, config/selection parity, multi-process workers, and the bundled plugins) has
landed. Development is now **conformance-driven**: steered by running ever more upstream test
suites under pytest-rs unchanged (see below). Landmark capabilities beyond the original scope:
entry-point autoload of third-party `pytest11` plugins (their own suites run under pytest-rs);
an in-process `pytester` backend (live `HookRecorder`, `getitem`/`getmodulecol` returning real
collector nodes, nested-run global-state isolation); the collector-tree `pytest_collect_file`/
`collect_directory`/`collectstart`/`collectreport` hook surface; `--pyargs`/`--junitxml` in
nested runs. Current per-suite pass rates are in `conformance/RESULTS.md` / the README table —
the live scoreboard, not this doc, is the source of truth for status.

## Conformance testing

Compatibility is verified by running the **upstream test suites of the libraries being
reproduced** under pytest-rs, as-is, in three categories:

- *pytest & plugin ecosystem* (the APIs pytest-rs reimplements): pytest itself,
  pytest-asyncio, pytest-mock, pytest-cov, pytest-xdist, pytest-split, pytest-benchmark,
  and anyio.
- *Third-party plugins* (not reimplemented — loaded as-is through the entry-point shim,
  their own suites run under pytest-rs): pytest-timeout, pytest-mypy, pytest-ruff,
  pytest-subtests, pytest-metadata, pytest-snapshot, pytest-icdiff, pytest-socket,
  pytest-order, pytest-repeat, pytest-instafail, pytest-env, pytest-rerunfailures,
  pytest-randomly, pytest-bdd, and a partial pytest-django.
- *Real-world projects* (drop-in evidence — their suites run unchanged): click, jinja,
  marshmallow, rich, attrs, more-itertools, packaging, httpx, starlette, fastapi,
  werkzeug, pandas, and scikit-learn (sharded). Many pass at or near 100%; see
  `conformance/RESULTS.md` for the live per-suite numbers.

Harness (`conformance/runner.py`):

- `conformance/suites.toml` pins each upstream repo at a release tag; the runner clones the
  tag (or uses the submodule checkout with `--local`), installs suite deps into a `--target`
  dir (dist-info included, so a suite's own `pytest11` entry point autoloads — how anyio and
  pytest-timeout exercise the autoload path), and runs file by file. File selection honors the
  suite's own `python_files` ini (e.g. pytest collects `testing/python/*.py`), so the
  scoreboard measures exactly what upstream collects rather than only `test_*.py`.
- Results land in `conformance/scoreboard/<platform>/*.json` (linux = canonical, CI
  bot-refreshed on main pushes; darwin = dev) and regenerate `conformance/RESULTS.md` plus
  the README table.
- CI gate: `conformance/expected/<name>.toml` pins files that must keep passing — the list
  only grows; a regression fails CI. `[excluded]` entries are explicit and justified (tests
  of pytest/pluggy internals, packaging tests). The release gate additionally requires
  ci-green and a drift-free scoreboard.
### Typing parity

A drop-in runner has to be drop-in for the *type checker* too: an adopting project runs
mypy over its suite, and a missing attribute on `pytest.FixtureRequest` or an
`Any | None`-typed `excinfo.value` produces hundreds of errors that have nothing to do with
the project's own code. Two checks cover it, both CI-gated:

- `conformance/typing_check.py` — a `reveal_type(...)  # revealed: <type>` corpus under
  `conformance/typing/`, for the precision of specific overloads (which `raises` form yields
  which `ExceptionInfo[E]`, what a `@pytest.fixture`-decorated function becomes).
- `conformance/typing_parity.py` — the same corpus problem attacked from the other end:
  mypy runs twice over each reimplemented plugin's *own test suite*, swapping only
  MYPYPATH between the real library's source (already checked out for the conformance run)
  and `crates/pytest-rs-core/py`. Errors only the shim run reports are gaps, recorded in
  `conformance/expected/typing_parity.toml`. The expectation is generated rather than
  written by hand, which is the point: a hand-maintained corpus can only assert what
  someone thought of, and the gaps that actually hurt were attributes nobody remembered to
  declare. Two flags are load-bearing — no `--ignore-missing-imports` and
  `--config-file /dev/null` — so that a shim which does not exist *at all* registers as a
  gap instead of resolving to `Any` and looking like perfect parity.

Accepted gaps stay in the baseline with a reason. The bulk of them are internals that exist
here only as Rust (`xdist.workermanage`, `pytest_benchmark.utils`, `FormattedExcinfo`'s
formatting methods): shipping Python modules purely so an upstream test can import them
would mean shipping code nothing runs. The rule for what *is* declared: only what the
engine's object really provides, so a type checker never promises an attribute that would
fail at run time.

### Shipped shim packages

`pytest`, `_pytest`, `pytest_mock`, `pytest_asyncio`, `pytest_cov` and `pytest_benchmark`
are installed into site-packages by the wheel, and extracted into the per-user shim dir by the
engine. Two invariants matter:

- They all live under `crates/pytest-rs-core/py` (maturin's `python-source`). maturin strips
  only that prefix from an `include` path, so a package kept in its own crate's `py/` dir is
  packaged as `site-packages/crates/<crate>/py/<pkg>/` — present in the wheel, not
  importable. The release workflow imports each one from a fresh venv to catch a regression.
- Extraction goes through `write_shim_file`, which renames a pid-unique sibling into place
  and gates on the existing file's length. The shim root is shared (named by version +
  content hash) across concurrent runs and forked workers, and a truncated `plugin.py` is
  indistinguishable from a complete one to `exists()` — that combination produced an
  INTERNAL ERROR at configure time before the writes became atomic.

- `pytester` is supported (nested sessions run the pytest-rs binary as the sub-runner),
  which is what unlocked the bulk of upstream behavioral tests. Its in-process APIs largely
  landed too (`parseconfig(ure)`, `runitem`, `getnode`/`getitems`/`collect_by_name`, a real
  `HookRecorder`). `getitem`/`getmodulecol` return live collector nodes — `Module`/`Class`/
  `Function` carrying `.obj`, a faithful `reportinfo()`, and a `Session.perform_collect()` that
  round-trips — so collector-introspection tests work. The main remaining gap is `spawn_pytest`
  (pexpect-driven interactive sessions, e.g. `--pdb` debugger tests).

## Risks

1. **Fixture scope/teardown ordering** — subtlest algorithm; port pytest's stack model, golden-test against real pytest.
2. **Assertion-rewrite line fidelity** — wrong line numbers poison every traceback; preserve line counts, snapshot-test failure output vs pytest.
3. **ruff crates unpublished** — git pin, isolate behind `assertion/` + `prescan` so a parser swap is contained.
4. **conftest/rootdir/import-mode semantics** — silent breakage of whole suites; implement `prepend` import mode first.
5. **cov accuracy vs coverage.py** — executable-statement set parity (multiline stmts, decorators, match); accept documented deltas in v1. (Branch coverage has since landed.)
6. **nodeid format parity** — split/cache/xdist all key on it; must match pytest exactly.
