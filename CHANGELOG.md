# Changelog

Notable changes per release. The release workflow uses the matching section
as the GitHub release notes (auto-generated notes are the fallback).

## v0.0.18 (2026-12-11)

### Added

- pytest's other option spellings: `--collectonly`, `--keepduplicates`,
  `--setuponly`, `--setupplan`, `--setupshow`, `--trace-config` and
  `--full-trace` (#163, #165). `config.option` / `getoption` now carry
  `keepduplicates`, `setuponly`, `setupplan`, `setupshow` and
  `code_highlight` with pytest's values.
- `--code-highlight={yes,no}`: `no` keeps colored output without
  highlighting source in tracebacks and assertion diffs (#165).
- Shim directories and `PYTEST_RS_EXE` launchers of other builds that are no
  longer used are removed (an hour idle, and not in use by a running
  process), so the per-user directory does not grow with every upgrade
  (#156).

### Changed

- **The engine runs inside your `python`.** The wheel ships the engine as an
  extension module (`pytest_rs._engine`) instead of an executable embedding
  libpython; `pytest-rs` is now a console script for `python -m pytest_rs`.
  On Linux a shared libpython runs Python code 10–25% slower than the
  statically linked `python` that uv (python-build-standalone) and most
  distributions ship, so CPU-bound tests ran that much slower than under
  pytest; they now run at the interpreter's own speed (#148). A shared
  libpython is no longer required (plain pyenv builds work).
- The wheel no longer contains the `pytest-rs-bin` executable; run
  `pytest-rs` or `python -m pytest_rs`.
- `PYTEST_RS_EXE` (the runner pytester's subprocess runs and `pytest.main()`
  start) points at a small launcher script in a private per-user directory
  (`$XDG_RUNTIME_DIR/pytest-rs`, else `<tmp>/pytest-rs-<uid>`).
- Wheels are built for CPython 3.13–3.15 (not free-threaded). Other
  interpreters install from the sdist, which needs a Rust toolchain.

### Fixed

- The shim packages are extracted into the same private per-user directory
  as the launcher, not a `/tmp/pytest-rs-<version>-<hash>` directory shared
  by every user: a second user on a Linux machine could not run pytest-rs,
  and imported code from a directory another user owned (#150). A directory
  another user owns or can write is refused with an error. `$XDG_RUNTIME_DIR`
  is used only when it is an existing directory of the current user (not one
  inherited through `su` / `sudo -E`, or removed at logout). The
  `<temp dir>/pytest-rs-<version>-<hash>` directories of 0.0.17 and earlier
  are left to the OS's temp cleanup.
- Failed comparisons drop the operands' `+  where` lines under a pytest
  assertion explanation (sequence diff, approx table), and follow the
  verbosity at the time of the failure, like pytest (#159).
- The `worker_id` fixture is session-scoped and both xdist fixtures carry
  xdist's docstrings (#166).
- `-n`: a SIGINT to the controller, or a Ctrl-C, ends the run like xdist
  with the `KeyboardInterrupt` banner and exit status 2, and a second one
  kills the workers without `node down` narration (#154).
- A closed stdout (`pytest-rs ... | head`) ends the run with exit status 1
  and no message instead of a panic with status 101 (#153).
- `conformance/runner.py --check` also reports an unpinned test file that
  died before running any test (#152).

## v0.0.17 (2026-11-26)

### Added

- `item.funcargs` like pytest: every fixture of the item's closure by name
  (autouse, transitive, `request`, direct `parametrize` arguments), filled at
  setup and reset to `None` after the item.
- pytest-asyncio's `asyncio: mode=...` header line, and the header's
  `plugins:` line lists the built-in plugins a run uses as
  `rs-<name>-<version>` (`rs-cov-0.0.17`): cov with `--cov`, asyncio with an
  `asyncio_*` setting, xdist with `-n`, split with `--splits`, benchmark with
  a `--benchmark-*` option, anyio with `anyio_mode`, mock with
  `mock_use_standalone_module`.

### Changed

- **Hook exceptions end the session like pytest.** An exception from a
  reporting or collection hookimpl (`pytest_runtest_makereport`,
  `pytest_runtest_logreport`, `pytest_report_teststatus`,
  `pytest_runtest_logfinish`, `pytest_warning_recorded`, `pytest_collection`,
  `pytest_collection_modifyitems`, `pytest_itemcollected`,
  `pytest_deselected`, `pytest_collection_finish`, `pytest_runtestloop`) is an
  `INTERNALERROR` with exit status 3, printed once and followed by the stats
  line, instead of going to stderr and being ignored. A
  `pytest_pycollect_makeitem` exception is a collection error of the module.
- **Collection hooks are called like pytest.** `pytest_collectstart`,
  `pytest_make_collect_report` and `pytest_collectreport` fire for every
  collector (session, directories, packages, modules, classes) through the
  plugin manager, also for conftests and plugins in a normal run;
  `pytest_pycollect_makeitem` gets the real `Module` / `Class` collector
  (`istestfunction`, `funcnamefilter`, `newinstance()`, ...) and is called
  for class members too; `pytest_exception_interact` fires for every failed
  phase, also without `--pdb`.
- Hooks get the same item objects `pytest_collection_modifyitems` got; every
  node has a `stash`; a unittest item's `obj` is the bound test method.
- pytest-asyncio: async tests it runs are `pytest_asyncio.plugin.Coroutine`
  items (`<Coroutine test_x>`, which pytest-split's `least_duration` sorts
  ties by); a failing async test's traceback starts at the test's frame;
  pending tasks are cancelled, then async generators and the default executor
  shut down before the loop closes, like `asyncio.Runner`.
- Native `--cov` resolves `--cov` values, `[run] source`, report file names,
  the coverage config and its data/report files against the current
  directory like coverage.py, not the rootdir.
- The header's `benchmark:` line is printed only when a `--benchmark-*`
  option is given.

### Fixed

- `--collect-only -qq` prints no closing `N tests collected` line.
- The short test summary for an import failure is the bare `ERROR path`;
  under `--collect-only` no blank line before the count after collection
  errors, and no `Interrupted` banner with `--continue-on-collection-errors`.
- The native `--cov` header names the platform by `sys.platform` (`darwin`,
  `win32`).
- The blank line after "collected N items" and a file's header are written
  when its first test starts, as pytest does.
- Typing: pytest's types on the shim's public API (`mypy --strict` passes
  where it passes with pytest), and `Session.exitstatus`.

## v0.0.16 (2026-11-24)

### Added

- **`--affected` (experimental): run only the tests affected by your
  changes.** It records which code units (functions, classes, module-level
  code), files, directories and Python subprocesses each test depends on, and
  on later runs selects the tests whose dependencies changed. It works with
  `-n` and before pytest-split's `--splits`, skips reading files that git
  proves unchanged, and `--affected-merge` combines records from sharded CI
  runs. Without an `--affected*` option nothing is recorded. See
  [docs/affected.md](docs/affected.md).
  - `[tool.pytest-rs.affected] import_time = "names"` (experimental) narrows
    a test's import-time dependencies to the module-level statements and
    class attributes whose names its code uses.
  - A record is used only by the pytest-rs version, Python and installed
    packages that wrote it, so the first run after upgrading runs everything.
- **`--splitting-granularity=file`**: pytest-split assigns whole test files to
  shards before importing them, so each shard imports only its own files.
- **Native `--cov` reads the rest of the coverage config**, like coverage.py:
  `[run] omit` / `include`, `[report] omit` / `include` / `exclude_also`,
  `[run] source` / `source_pkgs` for a bare `--cov`, `[run] data_file`,
  `[xml]` / `[lcov]` / `[json] output`, `[report] partial_branches` /
  `partial_also` / `partial_branches_always`, `skip_empty`, `sort` and
  `ignore_errors`.

### Changed

- **Native `--cov` matches coverage.py's numbers.** Statements and branches
  are analyzed like coverage.py's parser (multi-line statements, dead code,
  `__debug__`, class annotations before Python 3.14, `match`/`case`, `with`
  exits, exclusions), and branch events resolve to line arcs like
  coverage.py's branch resolver. Against coverage.py 7.17 / pytest-cov 7.1,
  every report matches on click and marshmallow, and statement and branch
  counts match on networkx.
- **XML and LCOV are rendered by coverage.py when it is installed**, like
  html and json already were. The XML `<source>` entries and file names are
  now relative to the `--cov` sources, as with pytest-cov, instead of to the
  rootdir. Without coverage.py, the native XML and LCOV now carry branch data.
- **In branch mode the `.coverage` file holds coverage.py's arc data**, per
  context with `--cov-context`; the `.coverage.pytest-rs-arcs` sidecar is no
  longer written.
- **`--cov-context=test` is much faster**: a line is reported once per
  context instead of on every execution (networkx: 248 s → 58 s).
- A measured file that cannot be read or parsed fails the reports, as in
  coverage.py, unless `[report] ignore_errors` is set.
- The assertion-rewrite cache is prefetched only for the files left after
  `pytest_collection_select_files`.

### Fixed

- **`-n` hooks match pytest-xdist**:
  - workers fire `pytest_collection_finish` and `pytest_sessionfinish`, and
    the controller no longer fires `pytest_collection_modifyitems`;
  - a hook error during a worker's collection is reported as `INTERNALERROR`
    and exits with status 3;
  - the summary no longer counts workers' deselected tests.
- `--collect-only` fires `pytest_sessionfinish`, so pytest-split's
  `--store-durations` and `--clean-durations` behave as upstream there.
- Native `--cov`:
  - a code object compiled under a non-Python file name (a template) no
    longer fails every report;
  - a custom `exclude_lines` replaces all of coverage.py's default
    exclusions (pragma, `...` stubs, `if TYPE_CHECKING:`), and the stub
    exclusion also matches a signature ending in `]: ...`;
  - an irrefutable `case` whose body is excluded is excluded too;
  - with `[run] relative_files`, the XML sources and file names stay
    relative;
  - `--cov=DIR` measures files imported through `pythonpath = ["."]`
    (file names with `/./`);
  - a loop's compound condition that jumps into the body is no longer
    reported as a partial branch.
- pytest-split's `least_duration` breaks ties between equal durations in the
  same order as pytest-split.

## v0.0.15 (2026-11-20)

### Added

- `--disable-warnings` / `--disable-pytest-warnings` (pytest's own option;
  previously "unrecognized arguments").

### Changed

- **`-n` hands work out as workers free up**, like pytest-xdist's
  LoadScheduling / LoadScopeScheduling, instead of pre-assigning every batch
  round-robin. A worker that draws faster tests no longer sits idle while
  another works through a fixed share. loadscope/loadfile/loadgroup grouping
  is unchanged.
- **Faster per-test and session-end overhead**:
  - the session-end gc runs after `pytest_unconfigure`, once on CPython (as in
    pytest 9.2), so a conftest that `gc.freeze()`s there no longer pays for a
    full-heap scan;
  - logging capture checks its cached logger list in O(1);
  - hook implementations are cached until the plugin list changes;
  - FD capture skips reading an empty capture file;
  - collection dedupes files with a hash set and finds a conftest's
    `collect_ignore` module without canonicalizing every module path.
- Under `-q` there is no blank line before the result line, the warnings
  summary shows at any verbosity, and the PASSES section only heads tests that
  captured output (and is skipped under `--tb=no`), as in pytest.

### Fixed

- **`-n` with a conftest `pytest_runtest_makereport` hook reported
  skip-marked tests as passed** (missing from the summary and the junit
  report).
- **`-n`: the controller now fires `pytest_runtest_logreport`** (conftest,
  plugins, reporter) for every worker report, as pytest-xdist does.
- **A test ending in setup (skip/skipif mark, `xfail(run=False)`) now reports
  its teardown phase too.**
- **Rootdir and config file**:
  - a plugin option's value pointing outside the project (`--durations-path
    /elsewhere/d.json`) no longer loses the project's `pytest.ini`;
  - pytest's `determine_setup` fallbacks are now used: a `setup.py` chain,
    each arg's own chain, no filesystem-root rootdir;
  - values of pytest's own options (`--basetemp DIR`, `-k EXPR`) are no
    longer taken as paths;
  - conftests above the rootdir up to `--confcutdir` load, with session-wide
    fixtures.
- A `-p` / entry-point plugin module's `pytest_runtest_logreport` was called
  twice per report.
- Parametrize ids escape explicit `pytest.param(id=...)` ids and name `\t`,
  `\r`, `\n` in bytes values, as pytest does.
- `-v` and `-q` count into one verbosity level (`addopts = -q` plus `-v` is
  the default level).
- `bench/suites.sh` runs again on a reused work-dir.

## v0.0.14 (2026-11-20)

pytest-rs now targets **pytest 9.2.0**: `pytest.__version__`, `-V`, the session
header and `minversion` report 9.2.0, and the behavior follows 9.2 (pytest's
own 9.2.0 test suite runs at 99% conformance under pytest-rs). pytest 9.0.3 is
no longer the reference version.

### Added

- **pytest 9.2 features**: `--max-warnings` / `max_warnings` and
  `ExitCode.MAX_WARNINGS_ERROR`; the `assertion_text_diff_style` and
  `parametrize_long_str_id_strategy` inis; typed `addini(type=...)` (plain
  types, unions, `Literal`) with native TOML value types; `pytest.register_fixture`;
  `--strict-markers` checking `-m` expressions; `Node.get_closest_marker(name,
  default)`; `pytest.PytestApproxDecimalToleranceWarning`; `report.id`; the
  `_pytest.nodeid` / `_pytest.approx` modules and 9.2's assertion comparison
  modules.
- **Startup plugin errors as in pytest 9.2** (#993/#12624): a plugin that cannot
  be found is a usage error (exit 4), one that raises while importing a
  `PluginImportFailure` (exit 3); `PYTEST_PLUGINS` also names entry points.
  Warnings raised while plugins import are reported as config-time warnings,
  and a plugin that skips itself gives `PytestConfigWarning: skipped plugin`.
- **Hook dispatch**: `pytest_collection` wrapper impls, `pytest_collectstart`
  for Module collectors, `pytest_runtest_makereport` per phase (with
  `call.excinfo`), `pytest_runtest_call` wrappers around the test body (old-style
  `hookwrapper=True` impls get pluggy's `Result`), `nextitem` for
  `pytest_runtest_protocol`, and `session.exitstatus` set in
  `pytest_sessionfinish` as the exit code.

### Changed

- **Native plugins follow their latest releases**: pytest-mock 3.17.0 (rebased
  on upstream: `SpyType`, spy and `resetall()` fixes), pytest-asyncio 1.5.0
  (upstream's `mark.asyncio` validation messages,
  `asyncio_default_fixture_loop_scope = fixture-scope`), pytest-benchmark 5.3.1
  (`pedantic(teardown=)`, `--benchmark-precision` / `--benchmark-confidence`,
  the upstream constructor) and anyio 4.16.0 (`--anyio-mode`).
- **Output matches pytest 9.2**: node duration units, `--no-summary` still runs
  plugin `pytest_terminal_summary` hooks, `--fixtures` line numbers,
  `--setup-show` layout, `pytest.warns` / `pytest.raises` / `RaisesGroup`
  failure messages, junitxml message shortening, assertion explanations
  (upstream 9.2's util/truncate), the program name in usage errors
  (`pytest` / `python -m pytest` / `pytest.main()`), a blank line after each
  `ERROR:` usage error, conftest/plugin header lines before `rootdir:`, and
  tomllib's wording for config-file TOML errors.
- **Stricter configuration, like pytest 9.2**: invalid values of the builtin
  `Literal` inis (`console_output_style`, `tmp_path_retention_policy`,
  `junit_family`, ...) and `-c` paths that are missing, directories or of an
  unsupported format stop at startup with a usage error; an installed plugin
  that fails to load ends the run instead of warning.
- Deprecated as in pytest 9.2, so they now warn: `@pytest.yield_fixture`,
  `pytest.console_main()`, `--pastebin`, `config.inicfg`,
  `_pytest.python.CallSpec2`.
- The session header shows the installed pluggy's version.
- `tmp_path`: per-prefix numbered dirs, retention pruning and lock removal at
  session finish, and a best-effort removal of passed tests' dirs under
  `tmp_path_retention_policy = "failed"` (pytest 9.2).

### Fixed

- **Concurrent pytest processes could delete each other's live basetemp** — a
  test that swaps `atexit.register` (pytest-xdist's own test suite does) ran the
  session's temp-dir cleanup at that test's end, so the basetemp lost its lock
  and another process's pruning removed it mid-session.
- **A conftest that skips itself stopped the whole run** — a conftest calling
  `pytest.importorskip` at module level for a missing module ended the run with
  "ImportError while loading conftest" (exit 4) once collection reached its
  directory. That directory is now skipped and the rest collected, as in
  pytest, also under `-n`. An initial conftest (on an argument's own path)
  that skips ends the run as an uncaught exception (traceback on stderr,
  exit status 1), as it does in pytest.
- **Class fixtures** written as `@pytest.fixture` over `@classmethod` are bound
  to the class (they failed collection), and over `@staticmethod` async and
  generator fixtures are recognised.
- monkeypatch's undo restores an instance's own attribute and survives a failed
  change; the cache keeps keys inside its directory and warns on failed writes;
  `caplog` captures non-propagating loggers; doctest option flags no longer leak
  between docstrings; a skipped unittest TestCase's fixtures no longer run.
- `config.getoption(name, default=None)` returns `None` for an unknown option.
- xdist workers publish `session.items` (pytest-django's database setup needs
  it), and a worker crash that spends the restart budget always says
  `replacing crashed worker`.
- Test files with non-UTF-8 names are collected; `-VV` and `--help` load the
  initial conftests like pytest.

### Removed

- **pytest 9.0.3 as the reference version** (and the code kept only for its
  compatibility, such as the 9.0-era `approx` implementation).

## v0.0.13 (2026-11-18)

### Added

- **Python 3.15 support** — wheels are built for CPython 3.15 alongside
  3.13 / 3.14 (pyo3 0.30.1), and CI regression-tests all three.

### Fixed

- **Collection evaluated deferred annotations on Python 3.14+** — the engine
  read test/fixture signatures with `inspect.signature()`'s default
  `Format.VALUE`, which on 3.15 evaluates every annotation while building the
  signature: a fixture annotated with a name that only exists under
  `TYPE_CHECKING` failed collection with `NameError`. Signatures are now read
  with `Format.STRING`, as upstream's `_pytest.compat.signature` does.
- **`Function._obj` was missing** — upstream keeps a test's callable there and
  some suites read it directly (pandas' extension-array tests do so in an
  autouse fixture, erroring every test). It is now an alias of `obj`.

## v0.0.12 (2026-07-27)

### Fixed

- **`pytest_runtest_teardown` was called without `nextitem`** — upstream's
  hookspec is `(item, nextitem)`, so a plugin or conftest written against it
  raised `TypeError: missing 1 required positional argument: 'nextitem'` on
  every single test. A suite loading such a plugin reported one error per test
  while the tests themselves still passed, which is easy to miss.
- **Plugin shims were in the wheel but not importable** — v0.0.11 shipped
  `pytest_mock` / `pytest_asyncio` / `pytest_cov` under
  `site-packages/crates/<crate>/py/`, because maturin strips only the
  `python-source` prefix from an `include` path. They now install where an
  import can find them, and the release workflow imports each from a fresh venv
  to keep it that way.
- **A truncated shim file broke runs permanently** — extraction used
  `fs::write` plus a skip-if-present check, so a process could import a file
  another was still writing (or a stump left by an interrupted run, forever
  after): `AttributeError: module 'pytest_mock.plugin' has no attribute
  '_configure'` at configure time. Extraction is now atomic (rename into place)
  and heals a short file.
- **A forked `-n` worker closed the stdout it inherited** — FD capture replaces
  `sys.stdout` with its own object, and a forked worker discarded the inherited
  capture by closing exactly that one, so anything that had bound `sys.stdout`
  before the fork (conftest imports run pre-fork) hit `ValueError: I/O operation
  on closed file` when it wrote later. alembic binds it as the default argument
  of `Config(stdout=sys.stdout)`, which made an adopting project's alembic CLI
  test fail under `-n` while passing under real pytest + xdist.
- **`_fixtureinfo.argnames`** is the function's own parameters, as upstream
  documents it, rather than the whole fixture closure.
- **A `-n` worker ran its tests with the cyclic garbage collector off** — gc is
  disabled during collection (its allocations trigger scans that free nothing)
  and restored once tests begin, but a forked worker never passed that restore.
  Anything a test left in a reference cycle therefore survived to the end of the
  run, and worker memory grew with the number of tests executed instead of
  levelling off. On a large suite this roughly halves peak memory.
- **A crashed `-n` worker could hang the run instead of ending it** — the
  replacement worker announces its own collection before accepting work, and on
  the two paths where the slot was already finished with nobody read that frame,
  so the replacement blocked writing it while the run waited for the
  replacement. Those paths no longer start a replacement, the two that can use
  one consume the frame, and the node-down line now reports how the worker died
  (`signal: 9 (SIGKILL)`, `exit status: 3`, ...) instead of only that it did.
- **A forked worker's abandoned capture streams triggered spurious warnings** —
  the streams a worker must not close (see above) were left for the garbage
  collector, whose finalizer then reported each as an unclosed file. Under
  `filterwarnings = error` those unraisable warnings failed whichever test was
  running. The worker now keeps them alive for its lifetime.
- **`filterwarnings` had no effect on the benchmark plugin's xdist warning** —
  it was written straight to stderr rather than emitted through the warnings
  machinery, so neither `error` nor a targeted `ignore` applied. It is now a
  real `PytestBenchmarkWarning` from `pytest_benchmark.logger` (a module the
  shim now provides, so a filter naming that class matches), and — since
  pytest-rs activates its benchmark plugin on every run — it is emitted only
  when the real pytest-benchmark is part of the environment, as upstream would.

### Performance

- **Branch coverage on Python 3.13 no longer re-records the same arc** — 3.13's
  `sys.monitoring` BRANCH event carries no direction, so a site is only
  disabled once both destinations have been seen; a branch that always resolves
  the same way therefore fires on every execution, tens of millions of times on
  a branch-heavy suite. Recording is idempotent, so only the first sighting of
  a destination now does any work. `--cov-branch` measured 46% faster on a
  one-sided hot loop, with byte-identical coverage output.
- **A cached `.pyc` is unmarshalled without copying it first**, and parametrize
  argname validation is skipped for functions that carry no parametrize mark.

### Added

- **Type annotations for the bundled plugins** — `pytest.FixtureRequest`,
  `pytest.Config` and the report classes now carry the surface the engine
  actually provides (they were bare stand-ins, so `request.config` or
  `report.when` was an attr-defined error in a caller's strict-mypy run);
  `ExceptionInfo.value` is typed `E` rather than `Any | None`;
  `skip`/`fail`/`xfail`/`exit` expose `.Exception` statically and return
  `NoReturn`; eleven missing public names are exported (`HookRecorder`,
  `CallInfo`, `TestShortLogReport`, `set_trace`, ...). One adopting suite went
  from 729 mypy errors to zero.
- **`pytest_benchmark` shim** — importable so
  `from pytest_benchmark.fixture import BenchmarkFixture` resolves, with the
  engine's own classes installed into it at configure time.
- **Differential typing-parity check** (`conformance/typing_parity.py`) — mypy
  runs over each reimplemented plugin's own test suite twice, against the real
  library and against the shim, and gates on the diff. This is what found the
  gaps above; a hand-written corpus cannot assert an attribute nobody
  remembered to declare.
- **How to install a third-party plugin** without its `pytest` dependency
  reinstalling the real distribution over pytest-rs's files — documented in the
  README, with a runnable `examples/third-party-plugin/`.

### Fixed (API surface)

- `ExceptionInfo.traceback` is settable again (upstream's is), so
  `excinfo.traceback = excinfo.traceback.filter(...)` no longer raises;
  `ExceptionInfo.group_contains`, `PluginManager.consider_module` /
  `enable_tracing`, and `longrepr.sections` / `addsection` were added.
- `pytest.raises(ValueError, int, "hello")` type-checks — the callable form no
  longer binds a ParamSpec that upstream deliberately avoids.

## v0.0.11 (2026-07-24)

### Fixed

- **Native plugin shims now shipped in the wheel** — `pytest_mock`,
  `pytest_asyncio`, and `pytest_cov` Python modules (with `py.typed` markers)
  are included in the wheel so that `from pytest_mock import MockerFixture`
  etc. resolve under mypy and standalone Python, not just inside the engine.
- **`pastebin` monkeypatch regression** — moving `from urllib.request import
  urlopen` to top-level broke `monkeypatch.setattr(urllib.request, ...)`;
  switched to `import urllib.request` + `urllib.request.urlopen(...)`.

### Changed

- **Stdlib lazy imports moved to top-level** across all Python shims (19
  files), eliminating per-call import overhead in hot paths.

## v0.0.10 (2026-07-23)

### Added

- **Precise mypy typing** — the standalone `py.typed`-marked shim now carries
  `@overload` signatures matching real pytest and the native plugin APIs:
  `pytest.raises()`, `pytest.fixture()`, `pytest.mark.parametrize()` /
  `pytest.param()`, `pytest.warns()` / `pytest.deprecated_call()`,
  `MonkeyPatch.setattr()`, `pytest_asyncio.fixture()` (PEP 695 generic
  syntax), and `mocker.patch()`. A `reveal_type`-based parity corpus
  (`conformance/typing/`) gated in CI ensures the inferred types stay exact.
- **`python -m pytest`** — `console_main()` now delegates to `main()`, which
  spawns the `pytest-rs` binary, so the standard `python -m pytest` invocation
  works as a drop-in replacement.

### Fixed

- **joblib / loky worker exit hang** — the process could hang for ~5 minutes
  at exit after running suites that use `joblib.Parallel(backend="loky")`
  (e.g. scikit-learn). pytest-rs now calls `threading._shutdown()` before
  `atexit._run_exitfuncs()`, matching CPython's normal shutdown order so
  loky's `_python_exit` terminates workers before `multiprocessing.util`'s
  `_exit_function` tries to join them.
- **`ShimFixtureDef.argnames`** — conftest/plugin `pytest_fixture_setup`
  hooks reading `fixturedef.argnames` (e.g. aiohttp's pytest plugin) no
  longer crash with `AttributeError`; the real dependency names are passed
  from Rust.
- **Missing re-exports** — `FixtureRequest`, `Config`, `Metafunc`, and
  `FixtureDef` are now re-exported from the top-level `pytest` package, so
  strict-mypy code using them in type annotations no longer gets
  name-defined errors.
- **`CaptureFixture`** is generic over `AnyStr`, matching upstream's
  signature.
- **Unguarded `iniconfig` import** in the `findpaths.py` shim could raise
  `ModuleNotFoundError` when `iniconfig` is not installed; it is now
  optionally imported.

## v0.0.9 (2026-07-21)

### Added

- **Standalone importable `pytest` package** — the shim under
  `crates/pytest-rs-core/py/{pytest,_pytest}` now ships as a real
  site-packages package via maturin's `python-source`/`include`, with PEP 561
  `py.typed` markers, a PATH-lookup fallback in `pytest.main()` when
  `PYTEST_RS_EXE` is unset, and a CI smoke test that does a bare `import
  pytest` with no engine involved.
- **xdist `-n` workers default to fork on unix** — `PYTEST_RS_DIST_SPAWN=1`
  is now the opt-out; spawn remains the only option on non-unix platforms.
  This is a coordinated multi-commit rework (see "xdist fork-mode" below).
- `_pytest.faulthandler` builtin plugin (`faulthandler_timeout`,
  dump-traceback-later, `--pdb` cancellation).
- `--pastebin=all/failed` via an OS-level fd tee, since native mode never
  routes output through a Python `TerminalWriter`.
- The `collect_imported_tests` ini option, to skip Module-collecting
  functions/classes merely imported from elsewhere.
- `pytest_internalerror` hook dispatch on session/protocol crashes (honoring
  `Exit` overrides and recording junitxml's internal testcase) — previously
  dead code that no Rust caller ever invoked.

### Changed

- **pytest's own suite** improves to 2 783/2 849 = 99.5% on Linux (from
  97.1%), with all-pass files roughly doubling (26 → 53) — driven by the
  hook-dispatch, collection, fixture, unittest, and `--help`/reporting fixes
  below.
- **pytest-order** reaches 134/134 = 100% (from 90.3%) — nested subprocess
  `-p` dotted-path plugins now resolve, since the checkout root is added to
  `PYTHONPATH` before spawning.
- **pytest-django** reaches 216/216 = 100% (from 99.1%) — already-configured
  Django settings are forwarded into a spawned subprocess.
- **pytest-snapshot** improves to 106/107 = 99.1% (from 95.3%) — better
  diff/assertion rendering fixed most failures; the one remaining
  bytes-repr-parens gap is a verified known failure.
- **pytest-cov** improves to 205/209 = 99.5% (from 99.0%) and is now pinned
  against regression, after a forked-worker rootdir fix made
  `--tx`-with-`--rsyncdir` nodeids consistent.
- **fastapi** reaches 2 464/2 464 (2 333 passed + 130 skipped + 1 known
  failure) = 100% (from 99.9%) — the missing `coverage` conformance dep for
  `test_fastapi_cli`'s subprocess invocation is now installed.
- **xdist worker collection**: fork is now the default; each forked worker
  reinitializes its own capture state, terminalreporter stand-in, and (for
  pytest-rs-cov) subprocess-coverage dump directory instead of inheriting the
  parent's; `--tx=popen//chdir` workers rsync before the fork point and
  recompute `rootdir`/`invocation_dir`/paths after the chdir;
  loadscope/loadfile/loadgroup batches are grouped by scope, not nodeid
  adjacency.
- **`--help`** renders pytest-rs's own core CLI options through argparse,
  matching upstream's grouping and wording, plus the ini-options listing and
  Environment variables section.
- **Assertion rewriting** shows a top-level `Call`/`Attribute` assert's
  runtime value plus a where-breakdown instead of static source text.
- **`unittest.TestCase`** gets the full upstream `TestCaseFunction` method
  surface (`addSkip`, `addExpectedFailure`, `addUnexpectedSuccess`,
  `addSubTest`, etc.) and independent `setUp`/call/`tearDown`/cleanup failure
  capture.
- **Performance**: source files and their rewritten `__pycache__` entries are
  prefetched in parallel background threads ahead of the sequential import
  loop (also applied to spawn-mode xdist workers' precollect pass);
  `pytest_cov`/pytest-rs-asyncio helper imports are deferred until actually
  needed; autouse fixture names and parametrized fixture `repr()` cache keys
  are precomputed/memoized. The earlier `-n --cov` slowdown anomaly on
  networkx is gone — `-n 3 --cov` is now a measured 2.2x speedup, following
  from the fork-mode default.

### Fixed

**Hook dispatch**

- Instance-registered `pytest_collection_modifyitems` hooks now run after
  native `--lf`/`--ff`/`--nf`/`--sw` reorder, and are stable-sorted by
  tryfirst/trylast tier.
- `firstresult` preserves a legitimate falsy value (`0`, `False`, empty)
  instead of collapsing it to `None`.
- Conftest/plugin hookimpl names are validated against known hookspecs,
  matching upstream's `check_pending()`.
- A conftest's plain `pytest_runtest_protocol`/`pytest_runtestloop` hookimpl
  fires before the native item-running loop, matching upstream ordering.
- `--trace` consults instance-registered `pytest_pyfunc_call` hooks and
  rereads the wrapped callable, instead of being a complete no-op.
- `_MakeReportPlugin`'s makereport fallback is marked trylast so the real
  report proxy wins the firstresult race.

**Collection**

- `item.parent` is populated with the enclosing Class/File/Session chain.
- Hook-relay `parent_class` uses an exact type match, not `isinstance`.
- Nodeids for collect-args outside rootdir are relativized against initial
  collection paths.
- Symlink components are preserved when canonicalizing CLI path args
  (including the trailing-slash case where a symlink is the last component).
- The path-not-found check is deferred until after `pytest_configure` fires.
- Conftest discovery globs each anchor's `test*` subdirectories, not just
  upward, matching upstream's `_try_load_conftest`.
- `pytest_generate_tests` fires in pytester's in-process item collector.
- The rootdir `Dir(".")` collectreport is only seeded in nested-run hook
  recording when the rootdir was an actual collection root.
- An empty-but-present parent nodeid is treated as a real parent.

**Fixtures**

- `request.node` resolves to the fixture's scope ancestor
  (module/class/session) instead of the leaf item; `request._pyfuncitem`
  keeps the true leaf.
- `pythonpath` ini entries are shlex-split and cleaned up from `sys.path` at
  teardown; `pytest_unconfigure` is now dispatched to instance-registered
  plugins too.
- `pytest_collection_modifyitems` fixturenames injection is synced into
  setup.

**unittest**

- Async test methods are routed through `_callSetUp`/`_callTestMethod`/
  `_callTearDown`.
- `TestCase` methods are collected in `pytester.getitems()` regardless of
  class name, as a real `TestCaseFunction`.
- `setUp`/call/`tearDown`/cleanup failures are captured independently
  instead of being lost to Python's finally-reraise.

**Capture, logging, and reporting**

- `--capture=sys`/`tee-sys` redirect `sys.stdout`/`stderr` to the dup'd fds
  correctly, not just `-s`.
- The global capture is resumed and flushed around early/hook-phase prints
  (`--cache-show`, `pytest_collection_modifyitems`) so they land on the real
  terminal in order instead of leaking into an outer capture buffer.
- Logging capture is armed for deferred scope teardowns, mirroring capture's
  own `begin_scope_teardown`.
- Root logger handler attachment is deferred until after `conftest.py`
  loads, matching upstream's `LoggingPlugin` timing.
- `_LiveLoggingStreamHandler`/`_LiveLoggingNullHandler` ported for API
  compatibility; the "Captured log"/live-cli levelname is colorized under
  `--color=yes` and ANSI codes are stripped from `caplog.text`.
- A multi-line failing statement's continuation lines are shown in
  tracebacks; a traceback's trailing local-variable lines are split into
  `ReprEntry.reprlocals`; all E-prefixed lines are joined in
  `_LongRepr.reprcrash`.
- A replacement terminalreporter's session header matches the native one;
  the native benchmark header line position/format is fixed.

**Session/error handling**

- `SystemExit` during collection is routed through the same
  `pytest_internalerror` dispatch and `INTERNAL_DONE` sentinel as
  sessionstart failures.
- `pytest_unconfigure` now runs before the session-end thread-exception
  check, so an `add_cleanup`-spawned thread's exception is seen and mapped
  to `INTERNAL_ERROR`.
- An un-claiming `pytest_runtest_protocol` hookimpl's own
  `runtestprotocol()` reports are merged into the native result instead of
  discarded.

**Plugin compatibility**

- **pytest-bdd**: `pytest_cmdline_main` fires so `--generate-missing` works;
  `target_fixture` override propagates to native dependency resolution;
  capture's installed-flag is restored when `pytest_cmdline_main` doesn't
  claim the run.
- **anyio**: an autouse `anyio_backend` fixture is detected even when a test
  never names it directly.
- **pytest-asyncio**: `--asyncio-mode=legacy` is accepted as an alias for
  `auto`, and config-time warnings fire through the always-record path so
  they aren't dropped during configure; the already-imported assert-rewrite
  warning is revived with corrected import ordering and gated on
  `--assert=plain`.
- Third-party plugin packages are marked for assertion rewrite before being
  loaded; each plugin's own `parser.getgroup()` heading renders in
  `--help`.

**Config/CLI**

- Native TOML config value types are validated in `getini`.
- `-p NAME`-loaded plugin modules are registered with the shim
  pluginmanager.
- The shared `Parser` is attached to `Pytester.parseconfig()`'s `Config` as
  `config._parser`.
- Explicit `--runpytest subprocess` is honored in `Pytester.runpytest()`;
  a `ValueError` when `--runpytest` is unregistered is fixed.
- `register_assert_rewrite` warns when called on an already-imported
  module.
- A real `pytestconfig` fixture and `getfixturemarker()` are added to the
  `_pytest.fixtures` shim.
- Clustered short flags (e.g. `-vs`) are recognized as disabling capture in
  nested pytester runs.
- `sys.modules`/`sys.path` are restored via `SysModulesSnapshot`/
  `SysPathsSnapshot` around pytester runs; `warnings.filters` is no longer
  wiped for nested in-process runs.
- In-process nested pytester runs get their own `--basetemp` instead of
  falling back to the outer session's.
- A lazy `Function._request` property is added so conftests reading
  `item._request` no longer hit `AttributeError`.
- Missing upstream docstrings ported for `monkeypatch`, `caplog`, `recwarn`,
  `linecomp`, `pytester`, and `testdir`.

**raises**

- `AbstractRaises.matches()` is honored for
  `xfail(raises=RaisesGroup/RaisesExc(...))`.
- `pytest.mark.usefixtures` is rejected on `pytest.param()`, matching
  upstream `ParameterSet.param()`.

## v0.0.8 (2026-07-13)

### Added

- **`--import-mode=append` and `--import-mode=importlib`** collection import modes.
- **Native `-f`/`--looponfail`** for xdist.
- **Per-test dynamic coverage contexts** — pytest-cov's `--cov-context=test`.
- **Richer assertion "where" explanations** — a recursive explain builder for
  `BinOp`/`UnaryOp`/`Attribute`/nested `Call` expressions, with repr'd values
  substituted for simple `Call` arguments.
- **Long-style tracebacks show each frame's own call arguments**, truncated
  unless `-vvv`.
- `_pytest.config.argparsing.DropShorterLongHelpFormatter` shim, so `--help`
  renders in real argparse style even when reached through a conftest/plugin's
  own `pytest_addoption`.

### Changed

- **pytest's own suite** improves to 2 714/2 849 = 97.1% on Linux (from 92.6%).
- **pytest-benchmark** reaches 122/123 = 100% (from 89.4%) — the xdist
  auto-disable warning matches upstream wording and now applies to workers
  (not just the controller), plus a `--benchmark-cprofile` report section, an
  argparse-style `benchmark:` help group, `benchmark.weave`/`patch` via
  `aspectlib`, and `pytest_benchmark_update_machine_info` firing before
  `machine_info` is serialized.
- **pytest-cov** improves to 204/209 = 99.0% (from 90.4%) — `[paths]` alias
  remap is applied at hit-record time so xdist workers merge into one
  canonical row, subprocess coverage dumps on `SIGTERM`, tracing is deferred
  until after `-p` plugin loading (warning instead of silently reporting no
  data), `@pytest.mark.no_cover` pauses measurement, `[report] fail_under` is
  honored from config files, and `LocalPath.visit`/`__lt__` are implemented.
- **pytest-mypy** improves to 75/78 = 98.7% (from 70.5%), with **pytest-django**
  (98.6%) and **pytest-env** (96.0%) also firming up, after fixing third-party
  plugin modules' hooks (`pytest_collection_finish`, `pytest_sessionfinish`,
  `pytest_terminal_summary`, `pytest_collection_modifyitems`) firing twice.
- **xdist worker-side collection hardened** — custom `pytest_collect_file`
  collectors, `-k`/`-m` selection, and `pytest_collection_modifyitems` now run
  in worker collection too; `pytest_configure` fires unconditionally at worker
  startup; plain load-mode batches chunk like upstream and respect `--maxfail`
  mid-chunk; `--rsyncdir` copies individual files, not just directories.
- Terminal output: nodeids are shown invocation-dir-relative (not
  rootdir-relative); streaming progress wraps at the terminal edge in the
  `times` style; a duplicate consecutive `--collect-only` item shows its leaf
  line.

### Fixed

- **Hook dispatch ordering** — `pytest_configure` fires in real pluggy LIFO
  order within each priority tier, `pytest_load_initial_conftests` fires
  before conftest loading, and `get_hookimpls()` synthesizes
  `pytest_load_initial_conftests` hookimpls.
- **`--pyargs` collection** resolves its import root per CLI argument instead
  of by generic `__init__.py` climbing, and falls back to a literal path when
  the module name doesn't resolve via `sys.path`.
- **Custom collectors** — a `pytest_collect_directory` hook drives a real
  top-down `Session`/`Dir` walk; a `pytest_collect_file` override adds a
  sibling node instead of relabeling the native `Module`'s class; conftest
  `pytest_collect_file` hooks are scoped to their own directory; a bare
  `pytest_collect_file` collector falls back to native module scanning.
- **Fixtures/parametrize** — usefixtures ordered into the scope-sorted closure
  setup; indirect parametrize cached at its wider parametrize scope;
  parametrization teardown bindings keyed on value, not index; a fixture with
  `params=[]` collects one skipped item, not zero; `ids=` values and
  parametrize argnames validated against the real fixture closure, with a
  dedicated error for parametrizing a defaulted argument; package-scoped
  fixtures cached per directory, not per module file.
- Assertion rewriting applies to aliased conftests loaded from path; a
  bare-`Name` assert (`assert x`) substitutes the runtime value; an exception
  chain's `__cause__` shows even when `__suppress_context__` is set; conftest
  `pytest_assertrepr_compare` is scoped to the running test's directory.
- **Config/CLI** — a plugin option given no value via `addopts`/CLI raises a
  proper `UsageError` with the usage synopsis prefixed; `--help` is deferred
  until after plugin option validation; `invocation_params.plugins`/`.args`
  populated correctly for every run; a blocked bundled plugin's CLI flags are
  rejected with a real usage error; `-p no:debugging` stops `pdb` from being
  eagerly imported.
- **Reporting** — a mid-test `KeyboardInterrupt`'s traceback renders after the
  summary (and the banner shows for a sessionstart abort too);
  `INTERNALERROR` formats in long style under `--fulltrace`; unittest
  subtests no longer fail their enclosing test, and non-failed subtests hide
  from the summary under `verbosity_subtests==0`.
- **pytester/in-process runs** — `runpytest_inprocess` always uses the
  in-process backend; a stale bare `"conftest"` module is purged before a
  nested run loads its own; a broken initial conftest warns instead of
  aborting (including under `--help`); `makepyfile` joins list/tuple sources
  line-by-line.
- `sys_path_prepend` always moves the path to the front; conftest discovery
  is restricted to explicit collection paths; an unmatched node-id forces
  `USAGE_ERROR` even without a collection error (#134); a non-iterable
  `pytest_plugins` is treated as no declaration (#3899); `pytest_configure`
  exceptions route to `INTERNALERROR` on stderr (#49); a `getsourcelines`
  failure surfaces "source code not available" (#553).

## v0.0.7 (2026-06-29)

### Added

- **pytest-benchmark plugin** — `@pytest.mark.benchmark` and the `benchmark`
  fixture work out of the box (89.4% conformance, 110/123).
- **xdist worker-side collection (spawn mode)** — workers now collect their own
  shard independently; `--rsyncdir` copies directories into worker chdirs.
- **`--durations` / `--durations-min`** output at the end of a run.
- **`pytest_warning_recorded` hook** dispatched for every captured warning,
  with `config.option.asyncio_mode` exposed for third-party plugin compat.
- **Class-level `pytest_generate_tests` / `pytest_make_parametrize_id`** hooks.
- **`Metafunc` class** exported from `_pytest.python`, with `CallSpec2`,
  `_calls`, indirect-type/argname validation, and pseudo-fixture registration.
- **`pytest_make_collect_report` hook** via `_CollectorProxy` collector tree.
- **Parametrize argname validation** against the function signature at collection
  time, with a clear error message on mismatch.
- **`setup_module` / `teardown_module`** discovered from `package/__init__.py`.
- **Dynamic fixture scope validation** at collection time (not only at call time).

### Changed

- **Warm-start performance** — 2–3× faster than vanilla pytest on medium suites.
  Shim files are no longer re-written on warm start; plugin scanning switches
  to `entry_points`. Hot-path `py.import` calls cached with `PyOnceLock`;
  test-duration timing moved to `std::time::Instant`.
- **New conformance suites** (44 total):
  - pydantic v2: 6 259/6 273 = 99.8%
  - networkx: 100%
  - sqlglot: 100%
  - pytest-aiohttp: 6/7 = 85.7%
  - pytest-benchmark: 110/123 = 89.4%
- **pytest-asyncio** reaches 268/268 = 100%.
- **pytest-subtests** reaches 32/32 = 100% (including xdist forwarding from workers).
- **pytest overall** improves to 2 636/2 849 = 92.5% on Linux.
- Source split: large Rust files refactored into submodules (`collecting.rs`,
  `config.rs`, `engine/`, `terminal/`, `runner/`) for maintainability.

### Fixed

- **xdist reliability** — worker crash detection during pre-collection; `KeyboardInterrupt`
  propagated from worker to controller; `--maxfail` stops pre-assigned batches;
  reports streamed before teardown to fix crash reporting; nodeid mismatch
  detected when parametrize produces non-deterministic ids; `-n` argument
  trims whitespace; `config.effective_args` used for worker argv.
- **Subtests xdist** — reports forwarded from worker to controller.
- `wasxfail` set correctly when `XFailed` is raised in a subtest context.
- `pytest_collectstart` fires for the `Session` proxy before the class loop.
- `@file` argument expansion; `--fulltrace` in pytester; `Config.parse()` with
  `addopts`/`override-ini`.
- Cooperative-constructor warning and diamond-inheritance check for `Item` subclasses.
- `NodeMeta` guard raises on direct `Node()` construction (upstream parity).
- `OptionGroup.options`, `Option.attrs()`, and venv auto-detection from binary path.
- `capfd` blocked when capture is disabled; `parse_filter` converts `ImportError`
  to `UsageError`; live-log routing; `--disable-plugin-autoload`.
- `pytest.approx` NaN handling with `nan_ok`, numpy array comparisons.
- Chained exception tracebacks (`__cause__` / `__context__`).
- `PytestReturnNotNoneWarning` emitted when a test returns a non-`None` value.
- Coroutine / async-generator return values detected as async test errors.
- `pytest-benchmark` suppresses `PytestBenchmarkWarning` from the warnings summary.

## v0.0.6 (2026-06-21)

### Added

- **Fixture request object on statically collected items** — `TopRequest`
  now exposes faithful `getfixturevalue` / `_fillfixtures` / `addfinalizer`
  / `applymarker`, scope-gated `request.cls` / `request.function`, and
  `request.fixturenames` reflecting the running item's scope-sorted closure
  (including dynamically requested fixtures). Pytester-collected items
  resolve their fixtures in-process.
- **Dynamic fixture scope** — `@pytest.fixture(scope=<callable>)` is
  evaluated at resolution time (#1781).
- **`--fixtures` / `--fixtures-per-test` / `--funcargs`**, with colored
  output and conftest-aware headers.
- **`pytest_fixture_setup` / `pytest_fixture_post_finalizer` hooks** fire
  for conftest plugins (most-specific baseid first).
- **Fixtures from plugin instances** registered during `pytest_configure`
  are now discovered (#2270).
- Collection honors **`python_classes` / `python_functions`** ini options
  and custom nodes from `pytest_pycollect_makeitem` / `makemodule`.
- **`--fulltrace`** in traceback rendering; `Pytester.getitem` / `getitems`
  accept a `Path`.

### Changed

- **Coverage statement counting aligned with coverage.py** (#1) — file
  discovery skips dotted/special-character names, `...`-only stub bodies and
  module/class docstrings are excluded, bare constant expressions are
  counted, statement-free files report 0 statements, and bare annotations
  are counted scope-aware (PEP 563/649). Verified to match coverage.py 7.x
  statement-for-statement on large real-world projects.
- **Fixtures set up in scope-sorted closure order** (true execution order),
  with the closure following override chains and honoring
  parametrize-ignored arguments; super-fixture parametrization propagates
  through override-reuse.
- Class methods are collected in definition order across the MRO.
- `pytest-rerunfailures` runs in-process (now 48/48) and `pytest-subtests`
  improves to 28/32 (unittest subtest skip location and SUBFAIL message).

### Fixed

- **Fixture scope errors** — `ScopeMismatch` (including via
  `request.getfixturevalue` from a fixture) and invalid scope values are
  detected and reported like upstream; fixture cache keys are scope-qualified
  so class teardown no longer evicts module fixtures.
- **Fixture setup exceptions are cached** so they aren't re-run per item,
  and finalizer teardown errors are grouped into a `BaseExceptionGroup`.
- `getfixturevalue(<own-name>)` resolves to the overridden super fixture;
  `getfixturevalue` of a parametrized fixture without a bound param is
  reported clearly; double-yield fixtures fail like `fail_fixturefunc`.
- Rich repr for fixture-not-found (full request chain) and recursive
  dependency errors; double `@pytest.fixture` and a fixture named `request`
  are rejected at collection.
- `@pytest.fixture`-decorated functions are skipped in xunit setup/teardown
  lookup; higher-scoped autouse fixtures run before xunit setup hooks.
- `-s` / `--capture=no` output is collected into inline `runpytest` results;
  import errors and import-file-mismatch surface from live collector nodes.
- A fixture discovery no longer errors on an evil `__getattr__` (#214); the
  `pluggy` import in `_pytest._code` is optional.

## v0.0.5 (2026-06-16)

### Added

- **Live collector-tree nodes** — `pytester.getitem` / `getmodulecol` now
  return real `Module` / `Class` / `Function` collectors: the module node
  carries `.obj`, `Function` / `Class` expose a faithful `reportinfo()`
  (0-based lineno + modpath), `getmodulecol().session.perform_collect()`
  round-trips, and `Function.originalname` / `callobj` / `<Function name>`
  repr work. The real `Class` / `Function` / `Module` are re-exported from
  `_pytest.python` so upstream `isinstance` checks pass.
- **`--pyargs`** collection arguments (`pkg.mod::Test::case`), including
  namespace-package resolution.
- **`--junitxml` in nested (pytester) runs**, so upstream's `test_junitxml`
  suite runs in-process.
- **Ported internals for pytest's own tests**: `IdMaker` (parametrization ID
  derivation), `getfuncargnames` / `num_mock_patch_args` / `ascii_escaped`
  (`_pytest.compat`), `_recursive_sequence_map` (`_pytest.python_api`), and
  an `_pytest.raises` shim (`RaisesExc` / `RaisesGroup` / `repr_callable`).
- The bundled pytester plugin registers its `pytester_example_path` marker.

### Changed

- **Conformance fidelity** — the runner now honors each suite's
  `python_files` ini. pytest's own `testing/python/*.py` (`collect.py`,
  `fixtures.py`, `metafunc.py`, `raises.py`, `approx.py`, `integration.py`,
  …) were silently unmeasured before; they are now collected like upstream
  does. This adds previously-invisible tests to the denominator, so the
  pytest headline conformance number drops while becoming honest.

### Fixed

- `pytest_collect_file` fires for every file (with `repr_failure` on
  collection errors), `pytest_collect_file` skips are honored, and a
  `pytest_collect_directory` hook can filter/skip directories.
- Nested in-process (`pytester`) runs isolate more global state: `--basetemp`
  validation, the `--runxfail` monkeypatch, warning-capture state, the
  plugin-manager registry, and `pytest.exit()` in `sessionfinish` /
  `UsageError` written to fd 2 so `result.stderr` captures them.
- Terminal / assertion / traceback fidelity: file paths shown relative to the
  invocation dir when rootdir differs, `saferepr` in the assertion fallback,
  multi-line `reprcrash.message` matching, no spurious blank line before the
  first traceback frame, and `--color` / `--showlocals` / fine-grained
  verbosity propagated into nested runs.
- `runpytest_inprocess` returns a `RunResult` (not a `HookRecorder`).

### Conformance

- pytest's own suite is now measured faithfully at **2231 / 2833** graded
  tests after including `testing/python/*.py`; the previously reported number
  excluded those files. `python/collect.py` 42 → 35 failures and
  `python/metafunc.py` 71 → 49 from the live-node and `IdMaker` work.

## v0.0.4 (2026-06-11)

### Added

- **Custom-collector subsystem** — `pytest_collect_file` hooks returning
  `File` / `Item` subclasses (via `Node.from_parent`) are surfaced through
  the plugin manager into `session.items`. This unlocks collector-based
  plugins: `pytest-mypy`, `pytest-ruff`, `pytest-snapshot`, `pytest-icdiff`,
  and friends now run their own suites.
- **A large in-process pytester surface**, so upstream's own
  pytester-driven tests run without a real in-process pytest:
  `Pytester.parseconfig` / `parseconfigure`, `runitem`, `getnode` /
  `getitems` / `collect_by_name` / `getmodpath`, a real `HookRecorder`
  (PluginManager hook-call monitoring), `SetupState`, `ExceptionInfo` /
  `CallInfo`, `SysModulesSnapshot` / `SysPathsSnapshot`, and `LineMatcher`
  match-logging.
- **15 new conformance suites** for popular plugins/frameworks:
  `pytest-mypy`, `pytest-ruff`, `pytest-subtests`, `pytest-metadata`,
  `pytest-snapshot`, `pytest-icdiff`, `pytest-socket`, `pytest-order`,
  `pytest-repeat`, `pytest-instafail`, `pytest-env`, `pytest-rerunfailures`,
  `pytest-randomly`, `pytest-bdd`, and a partial `pytest-django`.
- **Config subsystem** — `Parser.parse_known_args`, `parseconfig` fires
  conftest/plugin `pytest_addoption` over an ini type system, `--strict-config`
  + unknown-config-option validation, fine-grained `--verbosity` and verbosity
  inis, `required_plugins`, `confcutdir`, the `pythonpath` ini, `pytest.toml` /
  `.pytest.ini` discovery, and `[pytest]`-section detection in `.cfg` files.
- **Terminal reporting** — `console_output_style`
  (progress/count/classic/times), `XFAILURES` / `XPASSES` sections and
  `--xfail-tb`, `--showlocals` / `-l`, captured teardown sections in
  failures/passes, verbose skip/xfail reasons, and header testpaths /
  `--no-header`.
- **`--dist=loadscope` / `loadfile` / `loadgroup` reorder work units by
  descending size** (xdist's default), gated by `--loadscope-reorder` /
  `--no-loadscope-reorder`.
- `setup_function` / `teardown_function`, plugin/conftest
  `pytest_generate_tests` + indirect parametrize, `pytest_assertrepr_compare`
  plugin hooks, a `threading.excepthook` capture plugin, and
  `pytest_load_initial_conftests` + the `PYTEST_PLUGINS` env var.

### Fixed

- A `UsageError` raised in `pytest_configure` exits with code 4 and still
  runs `pytest_unconfigure`; `Skipped` raised from `pytest_ignore_collect` /
  `pytest_collect_file` hooks is handled rather than crashing.
- `--stepwise` now passes its full upstream suite (18/18), with an
  `INTERRUPTED` exit when the session sets `shouldstop`.
- `--assert=plain` disables the rewrite finder, and a non-string user
  message in a rewritten assert is formatted (not stringified raw).
- Symlinked test paths preserve the symlink name only for file symlinks,
  not directory symlinks (matching pytest's collection).
- The subprocess pytester restores the dynamic-loader path (and import path)
  across `mock.patch.dict(os.environ, clear=True)` so nested runs still start.
- A `pyproject.toml` `addopts` written as a TOML array (e.g.
  `["--strict-markers", "-ra"]`) is split into separate arguments instead of
  collapsing into one bogus token.
- A linelist ini given as a TOML array (e.g. `markers`) still merges a plugin's
  `config.addinivalue_line` appends, so `--strict-markers` recognizes
  plugin-registered marks (e.g. pytest-django's `django_db`).
- `pytester.inline_genitems` returns real `DoctestItem`s (with a
  `DoctestModule` / `DoctestTextfile` parent) for `--doctest-modules` and
  `--doctest-glob` collection.

### Performance

- Rewritten bytecode is cached as a hash-checked `.pyc` and GC is disabled
  during collection — warm collection of a large suite drops from ~40s to
  ~22.8s. Adds a profiling harness (A/B collect timing + py-spy `--native`
  flame graphs) under `bench/`.

### Conformance

- pytest's own suite: 1421 → 1885 of 2246 graded tests, spanning config,
  terminal reporting, collection, the in-process pytester API, and custom
  collectors.
- New plugin suites scored on first landing (e.g. `pytest-snapshot` 100/107,
  `pytest-socket` 59/65, `pytest-order` 85/134); `pytest-django` is partially
  integrated (Django framework support is ongoing).

### Internal

- `_pytester.py` (1936 lines) split into focused `_pytester_config`,
  `_pytester_linematcher`, and `_pytester_relay` modules.

## v0.0.3 (2026-06-08)

### Added

- **Terminal-reporter replacement** — `pytest-sugar` and `pytest-pretty`
  take over the output as-is (the engine suppresses its native rendering
  and drives the registered replacement through the same hooks pluggy
  would); their output is byte-diffed against real pytest in CI.
- **More third-party plugins work through the `pytest` shim**, gated by a
  functional smoke test: `pytest-timeout`, `inline-snapshot`,
  `pytest-run-parallel` (`--parallel-threads` really runs each test on N
  threads), plus `anyio`'s own plugin. The pluggy-lite hook relay now
  implements wrapper/hookwrapper semantics, and `pytest_addoption` hooks
  receive the `pluginmanager` argument.
- **`anyio`** runs through a native runner plugin (per-backend
  parametrization, async fixtures over asyncio/trio); its upstream suite
  is part of conformance.
- **pytest-xdist data exchange**: `pytest_configure_node` /
  `config.workerinput` / `config.workeroutput` / `pytest_testnodedown`,
  `--dist=loadgroup` (xdist_group batching), and `-x`/`--maxfail` under
  `-n`. Distributed conformance 67% → 92%.
- **`--ignore` / `--ignore-glob`** prune paths during collection
  (fnmatch with character classes), and `--rootdir` is validated.
- `PYTEST_ADDOPTS` is honored (between ini `addopts` and the command line).

### Fixed

- **`--stepwise` was entirely inert** — the flag never reached the runner,
  so it never stopped after the first failure. `--stepwise`,
  `--stepwise-skip`, and `--stepwise-reset` now work.
- **`--keep-duplicates`** doubles a directory passed twice, not just a
  file passed twice.
- `@pytest.mark.parametrize(ids=callable)` runs the idfn per value
  (matching pytest's `_idval`), no longer raising spurious duplicate-ID
  collection errors under strict id checking.
- `session.shouldfail` / `session.shouldstop` are sticky — once set they
  cannot be unset (pytest issue #11706).
- `_pytest.assertion.rewrite.AssertionRewritingHook` is importable and
  usable as an explicit loader; a module docstring containing
  `PYTEST_DONT_REWRITE` opts out of rewriting.
- Rewritten asserts no longer keep their compared values alive in the
  frame — leak tests using `weakref` + `gc.collect()` pass, and
  GC-retry-loop suites run dramatically faster.
- `-k` / `-m` expressions use a faithful port of pytest's expression
  parser (kwargs syntax, exact error messages); `pytest.raises`
  `ExceptionInfo` gains the upstream `repr` and `match()` honors
  PEP-678 `__notes__`.
- Inside a virtualenv, `sys.executable` points at the venv interpreter, so
  tests spawning subprocesses through it see the venv's packages.

### Coverage

- pytest-cov's upstream suite: 105 → 182 of 209 graded tests. `--cov-append`
  with branch coverage round-trips internal arcs through a sidecar file,
  `--cov-precision` / `[report]` precision/show_missing/skip_covered are
  honored, and `--cov`'s subprocess hook installs into the active
  virtualenv's site-packages too.

### Conformance

- pytest's own suite: ~1180 → 1421 of 2193 graded tests, across
  `unittest` lifecycle, `tmpdir`/`unraisable`/`deprecated`, marks,
  skipping, sessions, and terminal output.
- **Real-world drop-in**: `pydantic`'s full 11,545-test suite passes
  (byte-identical collection), and `click` / `jinja` / `marshmallow` /
  `rich` run unchanged as conformance gallery suites.

## v0.0.2 (2026-06-06)

### Fixed

- **macOS wheels work outside the build machine.** The engine now links a
  python-build-standalone CPython, so the recorded libpython reference
  keeps the plain `libpython3.X` leaf name the launcher resolves via the
  loader path. The v0.0.1 macOS wheels only worked on machines with a
  framework Python at `/Library/Frameworks` — use v0.0.2 instead.
- `@pytest.mark.parametrize` accepts the `argnames=` / `argvalues=` keyword
  spelling (collection raised IndexError before).
- `pytest.importorskip` failures skip at module level instead of erroring
  collection.
- Fixtures requested via `@pytest.mark.usefixtures` now parametrize the
  test like signature fixtures do (`request.param` was missing).
- The `norecursedirs` ini option is honored during collection (pytest's
  defaults, including `fnmatch` path patterns).

### Coverage

- **Branch coverage**: `--cov-branch` and `[run] branch = true` measure
  branch arcs natively (sys.monitoring BRANCH events; per-direction on
  CPython 3.14, dis-classified on 3.13), with Branch/BrPart report columns
  and `13->15` / `11->exit` missing annotations matching coverage.py.
- **Subprocess coverage**: python child processes measure themselves
  through an env-gated site hook (a pure-python port of the native
  collector, no coverage.py dependency) and their results merge into the
  session report — `subprocess.run(...)`-spawned scripts now show up, like
  pytest-cov's process startup hook.
- Multi-line statements fold onto their first line, matching coverage.py's
  statement counting.
- `[paths]` aliasing rewrites measured paths to their canonical form in
  reports.
- pytest-cov's upstream suite: 47 -> 105 of 209 graded tests since v0.0.1.

### Release pipeline

- Publishing now requires the tagged commit's CI to be green and the
  committed conformance results to match a fresh run, and asserts the
  built wheels reference libpython by its plain leaf name.
- Release binaries are stripped and thin-LTO'd (wheel 2.9 MB -> 2.7 MB).

## v0.0.1 (2026-06-06)

First public release: a drop-in compatible pytest runner written in Rust,
focused on speed.

### Runner

- Import-based collection (`test_*.py` / `*_test.py`, `Test*` classes,
  `conftest.py`, `python_files` / `norecursedirs` ini patterns)
- Fixtures: function/class/module/package/session scopes, autouse, generator
  teardown, dependencies, `request` surface, parametrized fixtures
- `@pytest.mark.parametrize` (stacked marks, `pytest.param` ids/marks,
  keyword spelling), skip/skipif/xfail, custom marks with `-m` selection,
  `--strict-markers`
- Assertion rewriting with pytest-style failure explanations: diffs for
  strings/sequences/sets/dicts/dataclasses, `-v`/`-vv` verbosity levels,
  runtime truncation (`truncation_limit_lines` / `truncation_limit_chars`)
- Output capture (`fd` / `sys` / `tee-sys` / `-s`), per-phase captured
  sections on reports, `capsys` / `capfd` / binary variants
- logging integration: `caplog`, `log_cli` live logging, `--log-file`
- pytest-compatible terminal output, exit codes, `-q`/`-v`, `--tb` styles,
  `-x`/`--maxfail`, `--lf`/`--ff`/`--nf` (cacheprovider), `--stepwise`,
  `--collect-only`, `--junitxml`, `--basetemp`, warnings summary and
  `filterwarnings`
- conftest plugin hooks (`pytest_runtest_logreport`, report proxies),
  third-party plugins via the `pytest11` entry point and the `pytest` shim

### Bundled plugin compatibility

- pytest-asyncio (strict/auto), pytest-mock, pytest-cov (native line
  collector), pytest-split, pytest-benchmark, and `-n` parallel runs
  (fork-based workers on unix, xdist-style scheduling)
- Any bundled plugin can be disabled per run (`-p no:NAME`) or excluded at
  build time (Cargo features)

### Conformance

- The upstream test suites of pytest 9.0.3, pytest-asyncio, pytest-mock,
  pytest-cov, pytest-xdist, pytest-split and pytest-benchmark run unchanged
  under pytest-rs, scored per file and gated in CI — current numbers in
  [conformance/RESULTS.md](https://github.com/Yasu-umi/pytest-rs/blob/main/conformance/RESULTS.md)

### Distribution

- Prebuilt wheels for linux x86_64/aarch64 (manylinux_2_28) and macOS arm64,
  CPython 3.13/3.14, plus an sdist; ~2.7 MB with all plugins included
- The `pytest-rs` command is a small launcher that resolves the active
  environment's libpython at startup and execs the engine

### Known limitations

- unix only (no Windows)
- no `--pdb` / debugger integration yet
- requires a CPython with a shared libpython (uv / python.org / Homebrew /
  conda / distro builds are fine; plain pyenv builds need
  `PYTHON_CONFIGURE_OPTS="--enable-shared"`)
