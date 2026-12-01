//! Interpreter bootstrap: shim install, plugin/conftest loading, py hook calls.

#[allow(unused_imports)]
use super::*;
use crate::collect::{ImportMode, file_nodeid, module_name_for, module_name_from_path};
use crate::fixture::FixtureRegistry;
use pyo3::types::{PyDict, PyList, PyModule};
use std::path::{Path, PathBuf};

/// An embedded interpreter does not activate a virtualenv on its own: when
/// VIRTUAL_ENV is set, add its site-packages via site.addsitedir — which
/// also processes .pth files (editable installs), unlike PYTHONPATH — and
/// move the added entries to the front so the venv shadows the base env.
pub fn activate_virtualenv(py: Python<'_>) -> PyResult<()> {
    // Pass the binary's own path into Python so it can detect the enclosing
    // venv on Linux where native binaries don't get the shebang activation.
    // Under a python host the interpreter already set up its own venv, and
    // current_exe is that interpreter, not a binary inside the venv.
    let exe_path = if crate::runner_exe::host_python().is_some() {
        String::new()
    } else {
        std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let locals = pyo3::types::PyDict::new(py);
    locals.set_item("_exe_path", &exe_path)?;
    py.run(
        c"
import glob as _glob
import os as _os
import site as _site
import sys as _sys

_venv = _os.environ.get('VIRTUAL_ENV')
if not _venv and _exe_path:
    # On Linux, a native binary at <venv>/bin/<name> is not subject to the
    # shebang venv-activation that Python scripts get.  Detect the venv from
    # pyvenv.cfg so `pip install pytest-rs` works without setting VIRTUAL_ENV.
    _venv_candidate = _os.path.dirname(_os.path.dirname(_os.path.abspath(_exe_path)))
    if _os.path.isfile(_os.path.join(_venv_candidate, 'pyvenv.cfg')):
        _venv = _venv_candidate
        _os.environ['VIRTUAL_ENV'] = _venv  # persist for child processes
if _venv:
    _venv = _os.path.abspath(_venv)
    _candidates = _glob.glob(_os.path.join(_venv, 'lib', 'python*', 'site-packages'))
    _candidates.append(_os.path.join(_venv, 'Lib', 'site-packages'))
    for _dir in _candidates:
        if _os.path.isdir(_dir) and _dir not in _sys.path:
            _before = len(_sys.path)
            _site.addsitedir(_dir)
            _added = _sys.path[_before:]
            del _sys.path[_before:]
            _sys.path[:0] = _added
    # Real pytest run from a venv has sys.executable = the venv python;
    # tests spawning subprocesses through sys.executable expect the venv
    # site-packages to be importable there.
    for _exe in (('bin', 'python'), ('Scripts', 'python.exe')):
        _candidate = _os.path.join(_venv, *_exe)
        if _os.path.isfile(_candidate):
            _sys.executable = _candidate
            break
",
        None,
        Some(&locals),
    )
}

/// Set up the embedded interpreter for a run: write the pytest shim package
/// to the per-user directory and prepend it to sys.path so `import pytest` resolves to us.
pub fn install_shim(py: Python<'_>) -> PyResult<PathBuf> {
    // The shims are imported without being read first: refuse to use a
    // directory another user owns or can write.
    crate::user_dir::ensure().map_err(|err| {
        pyo3::exceptions::PyOSError::new_err(format!(
            "pytest-rs cannot use its per-user directory for the pytest shims: {err}"
        ))
    })?;
    let shim_root = shim_root();
    // Only the first run of a build (the one that extracts its shims) looks
    // for other builds' directories to remove; one used within the last
    // hour, such as the build just replaced, is kept until a later build's
    // first run (`shim_lock`).
    let fresh = !shim_root.is_dir();
    // Held until exit, so a newer build never removes the directory while
    // this process may still import from it. Where flock is unavailable (a
    // temp dir on NFS: ENOLCK, some FUSE filesystems) the run goes on
    // without it and leaves the cleanup out, since it can neither protect
    // its own directory nor tell which others are in use.
    let locked = match crate::shim_lock::hold(&shim_root) {
        Ok(()) => true,
        Err(err) => {
            eprintln!(
                "pytest-rs: warning: cannot lock {} ({err}); not removing other builds' shims",
                shim_root.display()
            );
            false
        }
    };
    for (rel, content) in SHIM_FILES {
        let path = shim_root.join(rel);
        // write_shim_file skips a file already present at full length (shim_root
        // is named by a build-time content hash, so same length == same
        // content), heals a truncated one, and creates parent dirs only when it
        // actually writes — keeping a warm run at one stat per file.
        write_shim_file(&path, content)
            .map_err(|e| pyo3::exceptions::PyOSError::new_err(e.to_string()))?;
    }
    if fresh && locked {
        crate::shim_lock::remove_stale_around(&shim_root);
    }
    sys_path_prepend(py, &shim_root)?;

    // Under real pytest, `__main__` is the console script (or pytest's
    // `__main__.py` under `python -m pytest`) and always has a `__file__`.
    // The embedded interpreter's `__main__` has none, which breaks code
    // that monkeypatches it (e.g. anyio's to_process tests). Point it at
    // the shim's `pytest/__main__.py` — a real file with the upstream
    // name-guard, so re-importing it as `__mp_main__` (multiprocessing,
    // anyio workers) is a no-op `import pytest`.
    py.run(
        c"import sys
_main = sys.modules['__main__']
if not hasattr(_main, '__file__'):
    import os
    _main.__file__ = os.path.join(_shim_root, 'pytest', '__main__.py')
",
        None,
        Some(&{
            let locals = pyo3::types::PyDict::new(py);
            locals.set_item("_shim_root", shim_root.to_string_lossy())?;
            locals
        }),
    )?;

    // Expose the Rust-backed request type for `_pytest.fixtures` imports.
    let pytest_module = py.import("pytest")?;
    pytest_module.setattr("FixtureRequest", py.get_type::<crate::request::PyRequest>())?;
    // Pre-import modules that teardown (finalize_generator) imports lazily.
    // If a test replaces sys.implementation with a mock object that lacks
    // `cache_tag`, any fresh module import during teardown will fail with
    // AttributeError because the import machinery calls
    // importlib._bootstrap_external.cache_from_source() → sys.implementation.cache_tag.
    // _pytest.fixtures pulls in `inspect` which transitively imports `tokenize`
    // (and linecache); forcing them here ensures they are in sys.modules before
    // any test can monkey-patch sys.implementation.
    py.import("_pytest.fixtures")?;
    // Register a minimal plugin that provides pytest_runtest_makereport
    // default through the hook relay (plugins like pytest-subtests call
    // item.ihook.pytest_runtest_makereport). Marked trylast so it only
    // supplies the synthesized-from-scratch fallback when nothing else
    // answers the firstresult hook — pytest._reporter's _CoreMakeReport
    // (also trylast, registered later) returns the real Rust-built report
    // proxy and must win whenever it's present, otherwise hookwrapper
    // plugins that enrich the report (e.g. pytest-bdd's
    // pytest_runtest_makereport wrapper) mutate a throwaway object instead
    // of the one that actually reaches pytest_runtest_logreport/terminal
    // output.
    py.run(
        c"import _pytest.runner as _r
import pytest._pluginmanager as _pm
class _MakeReportPlugin:
    @staticmethod
    def pytest_runtest_makereport(item, call):
        return _r.pytest_runtest_makereport(item, call)
_MakeReportPlugin.pytest_runtest_makereport.pytest_impl = {'trylast': True}
_pm.pluginmanager.register(_MakeReportPlugin(), '_pytest.runner')
",
        None,
        None,
    )?;
    // The pytest-rs crate version, for the session-header "pytest-rs-X" tag
    // (a replacement TerminalReporter must match the native header).
    pytest_module.setattr("_rs_version", env!("CARGO_PKG_VERSION"))?;
    // pytest.Config: the config type, for annotations/isinstance (pytest-django).
    pytest_module.setattr("Config", py.get_type::<crate::request::PyConfig>())?;

    // Native config builder backing `pytester.parseconfig(*args)`: builds a
    // fresh in-process Config from command-line args (rootdir discovery, ini
    // reading, option parsing). Injected as a closure since the engine
    // exposes no Python extension module.
    let prepareconfig = pyo3::types::PyCFunction::new_closure(
        py,
        Some(c"_native_prepareconfig"),
        None,
        |args: &Bound<'_, pyo3::types::PyTuple>,
         _kwargs: Option<&Bound<'_, pyo3::types::PyDict>>|
         -> PyResult<Py<PyAny>> {
            let py = args.py();
            let arglist: Vec<String> = args.get_item(0)?.extract()?;
            super::prepare_config(py, arglist)
        },
    )?;
    py.import("_pytest.config")?
        .setattr("_native_prepareconfig", prepareconfig)?;

    // In-process nested run backing `pytester.inline_run`: builds a fresh
    // config + plugin set from args and runs a whole session in this process.
    // Returns the exit code; the Python wrapper handles sys.* snapshots, fd
    // capture and HookRecorder registration around it.
    let inline_run = pyo3::types::PyCFunction::new_closure(
        py,
        Some(c"_native_inline_run"),
        None,
        |args: &Bound<'_, pyo3::types::PyTuple>,
         _kwargs: Option<&Bound<'_, pyo3::types::PyDict>>|
         -> PyResult<Py<PyAny>> {
            let py = args.py();
            let arglist: Vec<String> = args.get_item(0)?.extract()?;
            let code = crate::engine::inprocess::run_inprocess(py, arglist)?;
            Ok(code.into_pyobject(py)?.into_any().unbind())
        },
    )?;
    pytest_module.setattr("_native_inline_run", inline_run)?;

    // runtestprotocol delegation (pytest-rerunfailures): the re-entrant phase
    // runner and the logreport capture sink that records what a delegated
    // protocol logs. Both are no-ops outside a delegated run.
    let run_phases = pyo3::types::PyCFunction::new_closure(
        py,
        Some(c"_native_run_item_phases"),
        None,
        |args: &Bound<'_, pyo3::types::PyTuple>,
         _kwargs: Option<&Bound<'_, pyo3::types::PyDict>>|
         -> PyResult<Py<PyAny>> { crate::runner::run_item_phases(args.py()) },
    )?;
    let capture = pyo3::types::PyCFunction::new_closure(
        py,
        Some(c"_native_capture_logreport"),
        None,
        |args: &Bound<'_, pyo3::types::PyTuple>,
         _kwargs: Option<&Bound<'_, pyo3::types::PyDict>>|
         -> PyResult<Py<PyAny>> {
            let py = args.py();
            let report = args.get_item(0)?;
            let captured = crate::runner::capture_logreport(py, &report)?;
            Ok(pyo3::types::PyBool::new(py, captured)
                .to_owned()
                .into_any()
                .unbind())
        },
    )?;
    let runner_mod = py.import("_pytest.runner")?;
    runner_mod.setattr("_native_run_item_phases", run_phases)?;
    runner_mod.setattr("_native_capture_logreport", capture)?;
    // Register the module-level sink so ihook.pytest_runtest_logreport reaches it.
    let sink = runner_mod.getattr("_logreport_sink")?;
    py.import("pytest._pluginmanager")?
        .getattr("pluginmanager")?
        .call_method1("register", (sink, "_logreport_sink"))?;

    // Assertion rewriting: rewrite `assert` in test modules at import time.
    py.import("pytest._rewrite")?.call_method0("install")?;

    // The embedded interpreter never runs Python's exit machinery, so a
    // block-buffered (piped) stdout would silently drop test prints.
    py.run(
        c"import sys
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(line_buffering=True)
    except (AttributeError, ValueError):
        pass
",
        None,
        None,
    )?;

    // The pytester fixture spawns this binary to run nested sessions.
    match crate::runner_exe::runner_exe() {
        Ok(exe) => {
            py.import("os")?
                .getattr("environ")?
                .set_item("PYTEST_RS_EXE", exe.to_string_lossy())?;
        }
        Err(err) => eprintln!(
            "warning: pytest-rs cannot provide a runner for subprocess runs \
             (PYTEST_RS_EXE; pytester's runpytest_subprocess, pytest.main): {err}"
        ),
    }

    // Embedded interpreters inherit argv[0] as sys.executable, which would
    // make `subprocess.run([sys.executable, ...])` re-run pytest-rs
    // recursively. Point it at the real python binary instead.
    py.run(
        c"import os, sys, sysconfig
if not os.path.basename(sys.executable).startswith('python'):
    for _name in ('python' + sysconfig.get_config_var('VERSION'), 'python3'):
        _candidate = os.path.join(sysconfig.get_config_var('BINDIR'), _name)
        if os.path.exists(_candidate):
            sys.executable = _candidate
            break
",
        None,
        None,
    )?;
    Ok(shim_root)
}

/// `pytest_plugins = "name"` / `pytest_plugins = (...)` in a test module:
/// import each named module and register its hooks and fixtures globally.
/// Bundled plugins (pytest_asyncio, ...) resolve to their shims and carry
/// no pytest_* hooks, so importing them here is a no-op.
pub(crate) fn register_pytest_plugins(
    py: Python<'_>,
    module: &Bound<'_, PyModule>,
    registry: &mut FixtureRegistry,
    hooks: &mut Vec<crate::session::PyHook>,
) -> PyResult<()> {
    let Ok(declared) = module.getattr("pytest_plugins") else {
        return Ok(());
    };
    let names: Vec<String> = match declared.extract::<String>() {
        Ok(single) => vec![single],
        Err(_) => match declared.try_iter() {
            // `from . import pytest_plugins` exposes the imported submodule
            // (a module object, not a name list) as pytest_plugins; upstream's
            // _get_plugin_specs_as_list returns [] for a ModuleType (#3899),
            // so treat a non-iterable value as no declaration instead of
            // raising TypeError mid-collection.
            Ok(iter) => iter
                .map(|name| name?.extract::<String>())
                .collect::<PyResult<_>>()?,
            Err(_) => vec![],
        },
    };
    if let Ok(rewrite_mod) = py.import("pytest._rewrite") {
        let py_names = pyo3::types::PyTuple::new(py, &names)?;
        let _ = rewrite_mod.call_method1("register_assert_rewrite", py_names);
    }
    load_named_plugins(
        py,
        &names,
        None,
        registry,
        hooks,
        &mut Vec::new(),
        &[],
        false,
    )
}

/// Render a startup plugin-loading error like upstream's main(): a
/// PluginImportFailure becomes the "\x00PLUGIN_IMPORT_FAILURE\x00" sentinel
/// carrying print_plugin_import_error's text (INTERNAL_ERROR), a UsageError
/// its bare message (USAGE_ERROR, "ERROR: <msg>"), anything else the
/// formatted exception.
pub fn plugin_load_error(py: Python<'_>, err: &PyErr) -> String {
    let failure = py
        .import("_pytest.config")
        .and_then(|m| m.getattr("PluginImportFailure"))
        .is_ok_and(|cls| err.is_instance(py, &cls));
    if failure {
        let text = py
            .import("pytest._tb")
            .and_then(|m| m.call_method1("format_plugin_import_error", (err.value(py),)))
            .and_then(|t| t.extract::<String>())
            .unwrap_or_else(|_| format_exception(py, err));
        return format!("\x00PLUGIN_IMPORT_FAILURE\x00{text}");
    }
    if is_usage_error(py, err) {
        return err.value(py).to_string();
    }
    format_exception(py, err)
}

/// True for pytest-rs's own internal shim modules (resolved via the
/// `_pytest.{name}` fallback import, e.g. `-p pytester`/`pytest_plugins =
/// ["pytester"]` resolving to `_pytest.pytester`). These lean on
/// `_pytest._stub.__getattr__` for anything not explicitly implemented, so
/// every attribute lookup — including any `pytest_*` hook name — returns a
/// callable stub; `instance_hook_impls` already excludes them by this same
/// name pattern when scanning `pluginmanager._plugins` for real hookimpls.
/// Registering one anyway would make hook-caller sites that don't share that
/// exclusion (`HookCaller.__call__`/`call_excluding`/`get_hookimpls`) treat
/// every hook as implemented by it and invoke the stub, raising
/// `NotImplementedError`.
fn is_internal_shim_module_name(name: &str) -> bool {
    name.contains("conftest") || name.starts_with("_pytest.") || name.starts_with("pytest.")
}

/// Import plugin modules by name (`-p NAME` / `pytest_plugins`) and register
/// their fixtures and pytest_* hooks globally. `consider_entry_points`
/// mirrors upstream's `import_plugin(modname, consider_entry_points=...)`:
/// only `-p NAME` (`consider_pluginarg`) passes `true` — `pytest_plugins`
/// and `PYTEST_PLUGINS` (`consider_module`/`consider_env`) always pass
/// `false` and resolve `name` as a literal importable module.
#[allow(clippy::too_many_arguments)]
pub fn load_named_plugins(
    py: Python<'_>,
    names: &[String],
    search_dir: Option<&Path>,
    registry: &mut FixtureRegistry,
    hooks: &mut Vec<crate::session::PyHook>,
    loaded_modules: &mut Vec<String>,
    // -p no:NAME specs. Real pytest processes every -p arg in CLI order in a
    // single pass, where a later "-p no:X" unregisters an earlier "-p X"
    // (pluggy's set_blocked() unregisters if already registered) — pytest-rs
    // instead resolves all `-p NAME` loads (this function) and all `-p
    // no:NAME` blocks (load_entrypoint_plugins's `blocked`) in two separate
    // passes, so a later no:NAME can't retroactively unregister an earlier
    // NAME's load. Skipping any name in `blocked` here approximates the
    // common case (block wins) without implementing real unregistration; the
    // reverse order (no:NAME before NAME, where upstream re-enables it) is
    // not handled.
    blocked: &[String],
    consider_entry_points: bool,
) -> PyResult<()> {
    for name in names {
        if consider_entry_points && blocked.contains(name) {
            continue;
        }
        // -p NAME first tries a matching pytest11 entry point by name (e.g.
        // "-p mycov" resolves the entry point named "mycov", whose module
        // may be named anything, such as "mycov_module" — not a literal
        // "mycov" module import) before falling back to a plain import.
        if consider_entry_points {
            let ep_globals = pyo3::types::PyDict::new(py);
            ep_globals.set_item("bundled", SKIPPED_DISTS.to_vec())?;
            ep_globals.set_item("target", name.as_str())?;
            py.run(
                c"import importlib.metadata\n\
bundled = {n.lower() for n in bundled}\n\
dist_name = lambda dist: (getattr(dist, 'metadata', None) or {}).get('Name') or ''\n\
result = next(((getattr(ep, 'module', None) or '', ep) for dist in importlib.metadata.distributions() for ep in dist.entry_points if ep.group == 'pytest11' and ep.name == target if dist_name(dist).lower() not in bundled), None)\n",
                Some(&ep_globals),
                None,
            )?;
            let found: Option<(String, Py<pyo3::PyAny>)> = ep_globals
                .get_item("result")?
                .map(|r| r.extract())
                .transpose()?
                .flatten();
            if let Some((module_name, ep)) = found {
                // A hook-less plugin module never appends to `hooks`, so
                // `loaded_modules` (scoped to this bootstrap call, unlike
                // the process-wide pluginmanager registry) also tracks it.
                let already = hooks
                    .iter()
                    .any(|hook| hook.plugin_module.as_deref() == Some(module_name.as_str()))
                    || loaded_modules.iter().any(|m| m == &module_name);
                if already {
                    continue;
                }
                // A failing load is a defect in the installed plugin
                // (PluginImportFailure, pytest 9.2 #993).
                let loaded = py
                    .import("pytest._pluginmanager")?
                    .call_method1("load_entry_point", (ep.bind(py),))?;
                if let Ok(module) = loaded.cast_into::<pyo3::types::PyModule>() {
                    register_fixtures_from(py, &module, "", registry)?;
                    let before = hooks.len();
                    scan_py_hooks(&module, "", hooks)?;
                    for hook in &mut hooks[before..] {
                        hook.plugin_module = Some(module_name.clone());
                    }
                    // Track the module in the shim pluginmanager (parity with
                    // load_entrypoint_plugins) so instance_hook_impls/
                    // instance_hook_funcs — the SOLE dispatch path for hooks
                    // fired via pluginmanager instances rather than
                    // session.py_hooks — see this plugin's hookimpls too.
                    if !is_internal_shim_module_name(&module_name) {
                        py.import("pytest._pluginmanager")?
                            .getattr("pluginmanager")?
                            .call_method1("register", (&module, name.as_str()))?;
                    }
                    loaded_modules.push(module_name);
                    continue;
                }
            }
        }
        // Check sys.modules first: importlib.import_module may fail for
        // non-module objects registered by tests (their __spec__ lacks
        // the _initializing attribute importlib probes).
        let modules = py.import("sys")?.getattr("modules")?;
        let plugin = match modules.get_item(name.as_str()) {
            Ok(obj) if !obj.is_none() => obj,
            _ => {
                // Upstream's import_plugin (pytest 9.2 #993): a plugin that
                // cannot be found is a UsageError, one raising while it
                // imports a PluginImportFailure; builtin and natively
                // implemented plugin names resolve to nothing to register.
                let search = search_dir.map(|d| d.to_string_lossy().into_owned());
                let plugin = py
                    .import("pytest._pluginmanager")?
                    .call_method1("import_named_plugin", (name.as_str(), search))?;
                if plugin.is_none() {
                    continue;
                }
                plugin
            }
        };
        // Re-registering an already-seen plugin would duplicate its hooks.
        let already = hooks
            .iter()
            .any(|hook| hook.plugin_module.as_deref() == Some(name.as_str()));
        if already {
            continue;
        }
        // Fixture/hook scanning only applies to real modules (non-module
        // plugin objects like test PseudoPlugins have no @pytest.fixture).
        let module_name: Option<String> = if let Ok(module) = plugin.cast::<pyo3::types::PyModule>()
        {
            register_fixtures_from(py, module, "", registry)?;
            let before = hooks.len();
            scan_py_hooks(module, "", hooks)?;
            for hook in &mut hooks[before..] {
                hook.plugin_module = Some(name.clone());
            }
            module
                .getattr("__name__")
                .ok()
                .and_then(|n| n.extract().ok())
        } else {
            None
        };
        // Track in the shim pluginmanager (parity with load_entrypoint_plugins)
        // regardless of module-ness, so a plain object plugin registered this
        // way is still reachable via config.pluginmanager.getplugin(name) —
        // except pytest-rs's own internal shim modules (see
        // is_internal_shim_module_name), which the `name` resolution's
        // `_pytest.{name}` fallback can reach (e.g. -p pytester).
        if !module_name.is_some_and(|n| is_internal_shim_module_name(&n)) {
            py.import("pytest._pluginmanager")?
                .getattr("pluginmanager")?
                .call_method1("register", (&plugin, name.as_str()))?;
        }
    }
    Ok(())
}

/// Distributions whose pytest11 plugin must not autoload under the shim:
/// the bundled set (pytest-rs replaces them natively) plus plugins known
/// to require real pytest internals at hook time. hypothesis works fully
/// as a library without its plugin (which only adds reporting/CLI
/// integration but calls pytest.Function & co. from its hooks).
pub(crate) const SKIPPED_DISTS: [&str; 7] = [
    "pytest-asyncio",
    "pytest-mock",
    "pytest-cov",
    "pytest-split",
    "pytest-benchmark",
    "pytest-xdist",
    "hypothesis",
];

/// Auto-load installed third-party plugins (`pytest11` entry points),
/// pytest's setuptools-plugin loading. `blocked` carries `-p no:NAME`
/// names (matched against the entry-point name and its module);
/// PYTEST_DISABLE_PLUGIN_AUTOLOAD disables the pass entirely. Unlike
/// pytest, a plugin that fails to import warns (PytestConfigWarning) and
/// is skipped instead of aborting the run: plugins built against real
/// pytest internals would otherwise make every run unusable.
pub fn load_entrypoint_plugins(
    py: Python<'_>,
    blocked: &[String],
    registry: &mut FixtureRegistry,
    hooks: &mut Vec<crate::session::PyHook>,
    distinfo: &mut Vec<String>,
    loaded_modules: &mut Vec<String>,
) -> PyResult<()> {
    if std::env::var_os("PYTEST_DISABLE_PLUGIN_AUTOLOAD").is_some() {
        return Ok(());
    }
    let globals = pyo3::types::PyDict::new(py);
    globals.set_item("bundled", SKIPPED_DISTS.to_vec())?;
    // (entry-point name, plugin module, dist Name, dist version, the
    // EntryPoint itself): the dist metadata feeds the "plugins:" header line
    // (pytest's _plugin_nameversions).
    //
    // Iterate distributions() and each dist's own .entry_points, like
    // pluggy's PluginManager.load_setuptools_entrypoints — not the
    // convenience entry_points(group='pytest11') function, which internally
    // dedupes distributions() by dist._normalized_name and crashes on a
    // minimal Distribution stub lacking that attribute. `ep.module` (not
    // `ep.value.split(':')[0]`) and `ep.load()` (not `py.import` on that
    // module name) are used so a test double overriding `.load()` runs its
    // own override rather than being bypassed (test_early_load_setuptools_name
    // monkeypatches importlib.metadata.distributions() with exactly such
    // stubs: a Distribution lacking `.metadata`/`._normalized_name`, and
    // EntryPoints whose `.load()` records call order instead of importing
    // `.value`, which they don't even define).
    // No sorting: pluggy's load_setuptools_entrypoints preserves the natural
    // distributions()/entry_points declaration order (load order is
    // observable — test_early_load_setuptools_name asserts on it).
    py.run(
        c"import importlib.metadata\n\
bundled = {name.lower() for name in bundled}\n\
dist_name = lambda dist: (getattr(dist, 'metadata', None) or {}).get('Name') or ''\n\
dists = [dist for dist in importlib.metadata.distributions() if any(ep.group == 'pytest11' for ep in dist.entry_points) if dist_name(dist).lower() not in bundled]\n\
result = [(ep.name, getattr(ep, 'module', None) or '', dist_name(dist), getattr(dist, 'version', None) or '', ep) for dist in dists for ep in dist.entry_points if ep.group == 'pytest11']\n\
from _pytest.config import plugin_rewrite_names\n\
rewrite_names = plugin_rewrite_names(dists)\n",
        Some(&globals),
        None,
    )?;
    let entrypoints: Vec<(String, String, String, String, Py<pyo3::PyAny>)> = globals
        .get_item("result")?
        .map(|result| result.extract())
        .transpose()?
        .unwrap_or_default();
    // Upstream marks every pytest11-registering distribution's own top-level
    // modules/packages for assertion rewrite BEFORE loading any of them
    // (Config._mark_plugins_for_rewrite) — so a plugin's internal `assert`
    // statements (e.g. pytest-snapshot's own equality check, whose message
    // a raised AssertionError re-wraps) get the same rich diff a test file's
    // asserts would, not a bare AssertionError. Must run before `ep.load()`
    // below: rewriting only takes effect on a module's first import.
    let rewrite_names: Vec<String> = globals
        .get_item("rewrite_names")?
        .map(|names| names.extract())
        .transpose()?
        .unwrap_or_default();
    if !rewrite_names.is_empty() {
        let py_names = pyo3::types::PyTuple::new(py, &rewrite_names)?;
        py.import("pytest._rewrite")?
            .call_method1("register_assert_rewrite", py_names)?;
    }

    for (ep_name, module_name, dist_name, dist_version, ep) in entrypoints {
        if blocked.contains(&ep_name) || blocked.contains(&module_name) {
            continue;
        }
        // Already loaded via -p NAME or a conftest's pytest_plugins. A
        // hook-less plugin module never appends to `hooks`, so
        // `loaded_modules` (scoped to this bootstrap call — unlike the
        // process-wide pluginmanager registry, which must not gate a nested
        // run's own bootstrap on the outer session's registrations) also
        // tracks it.
        let already = hooks
            .iter()
            .any(|hook| hook.plugin_module.as_deref() == Some(module_name.as_str()))
            || loaded_modules.iter().any(|m| m == &module_name);
        if already {
            continue;
        }
        // An installed plugin that cannot be loaded is a defect in that
        // plugin: PluginImportFailure (pytest 9.2 #993) ends the run.
        let loaded = py
            .import("pytest._pluginmanager")?
            .call_method1("load_entry_point", (ep.bind(py),))?
            .cast_into::<pyo3::types::PyModule>()
            .map_err(PyErr::from);
        let plugin = match loaded {
            Ok(plugin) => plugin,
            Err(err) => {
                let _ = warn_explicit_at(
                    py,
                    "PytestConfigWarning",
                    &format!("could not load plugin '{ep_name}': {}", err.value(py)),
                    module_name.as_str(),
                    0,
                );
                continue;
            }
        };
        register_fixtures_from(py, &plugin, "", registry)?;
        let before = hooks.len();
        scan_py_hooks(&plugin, "", hooks)?;
        for hook in &mut hooks[before..] {
            hook.plugin_module = Some(module_name.clone());
        }
        loaded_modules.push(module_name.clone());
        // Track the module in the shim pluginmanager so its custom-hook
        // impls are reachable via config.pluginmanager.hook.<name> and its
        // pytest_addhooks specs register (pluggy registration parity).
        // Register under the entry-point name (as pytest does) so
        // config.pluginmanager.getplugin("<ep_name>") resolves the module
        // (pytest-mypy's conftest patches plugin.MypyFileItem this way).
        py.import("pytest._pluginmanager")?
            .getattr("pluginmanager")?
            .call_method1("register", (&plugin, ep_name.as_str()))?;
        // The "plugins:" header label: pytest strips a leading "pytest-"
        // from the dist name and appends the version (_plugin_nameversions),
        // deduped.
        if !dist_name.is_empty() {
            let label = dist_name.strip_prefix("pytest-").unwrap_or(&dist_name);
            let entry = format!("{label}-{dist_version}");
            if !distinfo.contains(&entry) {
                distinfo.push(entry);
            }
        }
    }
    Ok(())
}

/// Import a conftest.py; its fixtures and pytest_* hooks are visible to
/// all items under its directory.
#[allow(clippy::too_many_arguments)]
pub fn collect_conftest(
    py: Python<'_>,
    rootdir: &Path,
    path: &Path,
    registry: &mut FixtureRegistry,
    hooks: &mut Vec<crate::session::PyHook>,
    mode: ImportMode,
    initial_paths: &[std::path::PathBuf],
) -> PyResult<()> {
    let module = if mode == ImportMode::Importlib {
        // importlib mode's per-file dotted names are already unique across
        // sibling directories (module_name_from_path's fallback), so the
        // "conftest" name-collision workaround below doesn't apply.
        import_module_for(py, rootdir, path, mode)?.1
    } else {
        let (basedir, module_name) = module_name_for(path);
        if mode == ImportMode::Append {
            sys_path_append(py, &basedir)?;
        } else {
            sys_path_prepend(py, &basedir)?;
        }
        // Conftests in nested directories (without __init__.py) all resolve to
        // the module name "conftest"; a plain import would alias them to the
        // first one imported. Import shadowed ones under a unique name instead.
        match conftest_alias_name(py, &module_name, path)? {
            Some(unique) => import_module_from_path(py, &unique, path)?,
            None => py.import(module_name.as_str())?,
        }
    };
    let conftest_dir = path.parent().unwrap_or(rootdir);
    // A conftest in a directory above the rootdir (reached through a
    // --confcutdir above it) has no Directory collector, so upstream attaches
    // its fixtures to the Session (_flush_pending_conftests_to_session).
    let above_rootdir = {
        let dir = conftest_dir
            .canonicalize()
            .unwrap_or_else(|_| conftest_dir.to_path_buf());
        let root = rootdir
            .canonicalize()
            .unwrap_or_else(|_| rootdir.to_path_buf());
        dir != root && root.starts_with(&dir)
    };
    let dir_nodeid = file_nodeid(rootdir, conftest_dir, initial_paths);
    let baseid = if above_rootdir || dir_nodeid.is_empty() || dir_nodeid == "." {
        String::new()
    } else {
        format!("{dir_nodeid}/")
    };
    // `pytest_plugins = [...]` in a conftest: the named modules' fixtures
    // and hooks register globally. Dotted names ("tests.fixtures.db")
    // resolve against the rootdir.
    sys_path_prepend(py, rootdir)?;
    register_pytest_plugins(py, &module, registry, hooks)?;
    register_fixtures_from(py, &module, &baseid, registry)?;
    scan_py_hooks(&module, &baseid, hooks)?;
    // Conftests are plugins too: custom-hook impls they define (e.g. an
    // override of pytest_timeout_set_timer) dispatch through the shim
    // pluginmanager's hook relay, LIFO like pluggy. Pass the conftest
    // path as the registration name so _importconftest's getplugin check
    // finds the already-loaded module and avoids a fresh import (which
    // would produce a distinct module object missing any mutated state).
    py.import("pytest._pluginmanager")?
        .getattr("pluginmanager")?
        .call_method1("register", (&module, path.to_string_lossy().as_ref()))?;
    // Populate _dirpath2confmods so pytester's _getconftestmodules(path)
    // returns the conftest module even after nested-run cleanup restores
    // _conftest_plugins.
    let kwargs = pyo3::types::PyDict::new(py);
    kwargs.set_item("consider_namespace_packages", true)?;
    let pathlib = py.import("pathlib")?.getattr("Path")?;
    let py_path = pathlib.call1((path.to_string_lossy().as_ref(),))?;
    let py_rootdir = pathlib.call1((rootdir.to_string_lossy().as_ref(),))?;
    let _ = py
        .import("pytest._pluginmanager")?
        .getattr("pluginmanager")?
        .call_method(
            "_loadconftestmodules",
            (&py_path, "prepend", &py_rootdir),
            Some(&kwargs),
        );
    Ok(())
}

/// A unique import name for a conftest whose module name is already taken
/// by a *different* file in sys.modules; None when a plain import is safe.
pub(crate) fn conftest_alias_name(
    py: Python<'_>,
    module_name: &str,
    path: &Path,
) -> PyResult<Option<String>> {
    let sys_modules = py.import("sys")?.getattr("modules")?;
    let Ok(existing) = sys_modules.get_item(module_name) else {
        return Ok(None);
    };
    let same_file = existing
        .getattr("__file__")
        .ok()
        .and_then(|file| file.extract::<String>().ok())
        .map(|file| {
            let existing_path = std::fs::canonicalize(&file).unwrap_or_else(|_| file.into());
            let this_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            existing_path == this_path
        })
        .unwrap_or(false);
    if same_file {
        return Ok(None);
    }
    let suffix: String = path
        .parent()
        .map(|dir| dir.to_string_lossy().replace(['/', '\\', '.', ':'], "_"))
        .unwrap_or_default();
    Ok(Some(format!("{module_name}@{suffix}")))
}

/// Import `path` per `--import-mode` (upstream `_pytest.pathlib.import_path`):
/// resolves the dotted module name for `mode` and imports it, returning the
/// name (for `TestItem.module_name` / doctest collection) and the module.
/// Prepend/append mutate `sys.path`; importlib never does, instead deriving
/// a name that is unique per file so same-named files in different, non-package
/// directories don't collide in `sys.modules`.
pub(crate) fn import_module_for<'py>(
    py: Python<'py>,
    rootdir: &Path,
    path: &Path,
    mode: ImportMode,
) -> PyResult<(String, Bound<'py, PyModule>)> {
    match mode {
        ImportMode::Prepend | ImportMode::Append => {
            let (basedir, module_name) = module_name_for(path);
            if mode == ImportMode::Prepend {
                sys_path_prepend(py, &basedir)?;
            } else {
                sys_path_append(py, &basedir)?;
            }
            // A file name that isn't valid UTF-8 (`test_\udcff.py` on Linux)
            // has no importable name a Rust string can spell: import it from
            // its path under the lossy name instead.
            if path.file_stem().is_some_and(|stem| stem.to_str().is_none()) {
                let module = import_module_from_path(py, &module_name, path)?;
                return Ok((module_name, module));
            }
            let module = py.import(module_name.as_str())?;
            Ok((module_name, module))
        }
        ImportMode::Importlib => {
            let (basedir, module_name) = module_name_for(path);
            let sys_modules = py.import("sys")?.getattr("modules")?;
            // An __init__.py chain was walked up to basedir (upstream's
            // resolve_package_path found a real package): the dotted name's
            // parents are real packages, which may do their own absolute
            // intra-package imports (e.g. `from pkg.sub import x`) — expose
            // basedir on sys.path only for the moment of import so a normal
            // dotted `import_module` resolves the whole parent chain via
            // real spec-based imports (with correct __path__), then remove
            // it again. Only the *first* file under a given package tree
            // needs this: later imports resolve via the already-cached
            // parent packages in sys.modules, no sys.path needed.
            if basedir != path.parent().unwrap_or(Path::new(".")) {
                if let Ok(existing) = sys_modules.get_item(&module_name) {
                    return Ok((module_name, existing.cast_into::<PyModule>()?));
                }
                let module = import_real_package_module(py, &basedir, &module_name)?;
                return Ok((module_name, module));
            }
            // No package found: fall back to a root-relative unique name
            // (module_name_from_path) that stays distinct across sibling
            // directories with same-named files.
            let module_name = module_name_from_path(path, rootdir);
            if let Ok(existing) = sys_modules.get_item(&module_name) {
                return Ok((module_name, existing.cast_into::<PyModule>()?));
            }
            let module = import_module_from_path(py, &module_name, path)?;
            insert_missing_modules(py, &module_name)?;
            Ok((module_name, module))
        }
    }
}

/// Import a real `__init__.py`-rooted package's module by dotted name,
/// exposing `pkg_root` on `sys.path` only for the duration of the import
/// (never left mutated afterward, unlike prepend/append) so Python's normal
/// import machinery can resolve the whole parent chain — and any absolute
/// intra-package imports the modules themselves perform — correctly.
fn import_real_package_module<'py>(
    py: Python<'py>,
    pkg_root: &Path,
    module_name: &str,
) -> PyResult<Bound<'py, PyModule>> {
    let sys_path = py.import("sys")?.getattr("path")?;
    let sys_path = sys_path.cast::<PyList>().map_err(PyErr::from)?;
    let entry = pkg_root.to_string_lossy().to_string();
    let already_present = sys_path
        .iter()
        .any(|e| e.extract::<String>().ok().as_deref() == Some(entry.as_str()));
    if !already_present {
        sys_path.insert(0, &entry)?;
    }
    let result = py.import(module_name);
    if !already_present
        && let Some(idx) = sys_path
            .iter()
            .position(|e| e.extract::<String>().ok().as_deref() == Some(entry.as_str()))
    {
        sys_path.del_item(idx)?;
    }
    result
}

/// upstream `_pytest.pathlib.insert_missing_modules`: `--import-mode
/// importlib` may register a module under a multi-part dotted name (e.g.
/// "tests_a.test_foo"); create placeholder parent packages so the dotted
/// chain is importable/attribute-accessible like a real package. A parent
/// name that resolves to a *real* importable module (e.g. reachable via
/// `pythonpath =`) is preferred over a placeholder stub (upstream #9645).
fn insert_missing_modules(py: Python<'_>, module_name: &str) -> PyResult<()> {
    let sys = py.import("sys")?;
    let sys_modules = sys.getattr("modules")?;
    let meta_path_empty = sys.getattr("meta_path")?.len().unwrap_or(0) == 0;
    let module_type = py.import("types")?.getattr("ModuleType")?;
    let importlib = py.import("importlib")?;
    let mut current = module_name.to_string();
    while let Some(idx) = current.rfind('.') {
        let parent_name = current[..idx].to_string();
        let child_name = current[idx + 1..].to_string();
        let parent = match sys_modules.get_item(&parent_name) {
            Ok(existing) => existing,
            Err(_) => {
                let imported = if meta_path_empty {
                    None
                } else {
                    importlib
                        .call_method1("import_module", (parent_name.as_str(),))
                        .ok()
                };
                match imported {
                    Some(real) => real,
                    None => {
                        let placeholder = module_type.call1((parent_name.as_str(),))?;
                        sys_modules.set_item(&parent_name, &placeholder)?;
                        placeholder
                    }
                }
            }
        };
        if !parent.hasattr(child_name.as_str())? {
            let child = sys_modules.get_item(&current)?;
            parent.setattr(child_name.as_str(), child)?;
        }
        current = parent_name;
    }
    Ok(())
}

/// Import a module from an explicit file path under the given name
/// (importlib spec machinery; registers it in sys.modules).
pub(crate) fn import_module_from_path<'py>(
    py: Python<'py>,
    name: &str,
    path: &Path,
) -> PyResult<Bound<'py, PyModule>> {
    let sys_modules = py.import("sys")?.getattr("modules")?;
    if let Ok(existing) = sys_modules.get_item(name) {
        return existing.cast_into::<PyModule>().map_err(Into::into);
    }
    let util = py.import("importlib.util")?;
    let spec_from_file_location = util.getattr("spec_from_file_location")?;
    let spec = match path.to_str() {
        Some(location) => spec_from_file_location.call1((name, location))?,
        // Not valid UTF-8: PyO3's path conversion decodes it with
        // surrogateescape, like os.fsdecode, so the file is still found.
        None => spec_from_file_location.call1((name, path))?,
    };
    // spec_from_file_location bypasses sys.meta_path, so the assertion-rewrite
    // finder never sees modules loaded this way — notably the 2nd+ shadowed
    // conftest in an in-process run, imported under an alias (the plain
    // "conftest" name is taken). Mirror _RewriteFinder.find_spec: when the
    // file is a rewrite target and rewriting is enabled, swap in _RewriteLoader
    // so the asserts are rewritten (a fixture teardown `assert False` then
    // reads "assert False", not bare "AssertionError").
    let origin: String = spec.getattr("origin")?.extract().unwrap_or_default();
    let rewrite_mod = py.import("pytest._rewrite")?;
    let enabled: bool = rewrite_mod
        .getattr("_rewrite_enabled")?
        .extract()
        .unwrap_or(true);
    let is_target: bool = enabled
        && rewrite_mod
            .getattr("_is_rewrite_target")?
            .call1((origin.as_str(),))?
            .extract()
            .unwrap_or(false);
    if is_target {
        let loader = rewrite_mod
            .getattr("_RewriteLoader")?
            .call1((spec.getattr("name")?, origin.as_str()))?;
        spec.setattr("loader", loader)?;
    }
    let module = util.getattr("module_from_spec")?.call1((&spec,))?;
    sys_modules.set_item(name, &module)?;
    spec.getattr("loader")?
        .call_method1("exec_module", (&module,))?;
    module.cast_into::<PyModule>().map_err(Into::into)
}

/// Scan a conftest module for pytest_* hook functions.
pub fn scan_py_hooks(
    module: &Bound<'_, PyModule>,
    baseid: &str,
    hooks: &mut Vec<crate::session::PyHook>,
) -> PyResult<()> {
    for (key, value) in module.dict().iter() {
        let Ok(name) = key.extract::<String>() else {
            continue;
        };
        // Upstream (pluggy's parse_hookimpl_opts) only ever considers a
        // hookimpl candidate via inspect.isroutine(method) — a class named
        // e.g. `pytest_something` (issue #3775) is callable but not a
        // routine, so it's never treated as a hook at all, not even an
        // unrecognized one.
        if name.starts_with("pytest_")
            && value.is_callable()
            && !value.is_instance_of::<pyo3::types::PyType>()
        {
            // Read @pytest.hookimpl(trylast=True/tryfirst=True) from the
            // function's pytest_impl dict (set by our hookimpl decorator).
            let get_bool_flag = |flag: &str| -> bool {
                value
                    .getattr("pytest_impl")
                    .ok()
                    .and_then(|d| d.cast_into::<pyo3::types::PyDict>().ok())
                    .and_then(|d| d.get_item(flag).ok().flatten())
                    .and_then(|v| v.extract::<bool>().ok())
                    .unwrap_or(false)
            };
            let trylast = get_bool_flag("trylast");
            let tryfirst = get_bool_flag("tryfirst");
            let optionalhook = get_bool_flag("optionalhook");
            hooks.push(crate::session::PyHook {
                name,
                func: value.unbind(),
                baseid: baseid.to_string(),
                plugin_module: None,
                trylast,
                tryfirst,
                optionalhook,
            });
        }
    }
    Ok(())
}

/// During an in-process nested run, notify the plugin manager's call
/// monitors (a HookRecorder) of a hook invocation with its live kwargs, so
/// `getcalls` observes the call — including custom hooks the native engine
/// dispatches directly rather than through pluggy. No-op on the outer run
/// (recording depth is zero, so this never crosses into Python).
pub fn record_hook(py: Python<'_>, name: &str, available: &[(&str, Py<PyAny>)]) {
    if !crate::engine::inprocess::recording() {
        return;
    }
    let kwargs = PyDict::new(py);
    for (key, value) in available {
        let _ = kwargs.set_item(key, value.bind(py));
    }
    let _ = py
        .import("pytest._pluginmanager")
        .and_then(|m| m.getattr("pluginmanager"))
        .and_then(|pm| pm.call_method1("record_hook", (name, kwargs)));
}

/// Call a conftest/plugin hook with only the keyword arguments its
/// signature requests, without driving generator results — callers that
/// wrap a phase (hookwrappers) advance/finish the generator themselves.
pub fn call_py_hook_raw(
    py: Python<'_>,
    func: &Py<PyAny>,
    available: &[(&str, Py<PyAny>)],
) -> PyResult<Py<PyAny>> {
    let func = func.bind(py);
    let accepted = param_names(py, func)?;
    // Build positional args in parameter-declaration order so that the
    // call goes through _hook_call(func, args), which puts "args" in the
    // call frame.  This makes INTERNALERROR tracebacks match pytest's
    // detection pattern (*INTERNAL*args*).
    let args_vec: Vec<pyo3::Bound<'_, pyo3::PyAny>> = accepted
        .iter()
        .filter_map(|name| {
            available
                .iter()
                .find(|(k, _)| *k == name.as_str())
                .map(|(_, v)| v.bind(py).clone())
        })
        .collect();
    let args_tuple = pyo3::types::PyTuple::new(py, args_vec)?;
    let hook_call = py.import("pytest._pluginmanager")?.getattr("_hook_call")?;
    Ok(hook_call.call1((func, args_tuple))?.unbind())
}

/// Call a conftest hook with only the keyword arguments its signature
/// requests. Generator hooks (pytest wrapper style: `return (yield)`) are
/// driven to completion: setup before the yield, the rest right after.
pub fn call_py_hook(
    py: Python<'_>,
    func: &Py<PyAny>,
    available: &[(&str, Py<PyAny>)],
) -> PyResult<Py<PyAny>> {
    let result = call_py_hook_raw(py, func, available)?;
    let result = result.bind(py);

    let inspect = py.import("inspect")?;
    let is_generator: bool = inspect
        .getattr("isgenerator")?
        .call1((result,))?
        .extract()?;
    if !is_generator {
        return Ok(result.clone().unbind());
    }
    // Drive the wrapper: run to the yield, then to completion.
    let next_fn = py.import("builtins")?.getattr("next")?;
    if let Err(err) = next_fn.call1((result,)) {
        if err.is_instance_of::<pyo3::exceptions::PyStopIteration>(py) {
            return Ok(py.None());
        }
        return Err(err);
    }
    match result.call_method1("send", (py.None(),)) {
        Ok(_) => Err(pyo3::exceptions::PyRuntimeError::new_err(
            "conftest hook wrapper yielded more than once",
        )),
        Err(err) if err.is_instance_of::<pyo3::exceptions::PyStopIteration>(py) => Ok(py.None()),
        Err(err) => Err(err),
    }
}

/// Extract collect_ignore and collect_ignore_glob entries from a conftest module.
/// conftest_path is the absolute path to the conftest.py file; we look it up
/// in sys.modules by matching __file__. conftest_dir is the directory of that
/// conftest; relative paths in collect_ignore are resolved relative to it.
/// Returns (paths, globs).
pub fn extract_collect_ignores(
    py: Python<'_>,
    conftest_dir: &Path,
    conftest_path: &Path,
) -> (Vec<PathBuf>, Vec<String>) {
    let conftest_str = conftest_path.to_string_lossy();
    let conftest_canonical =
        std::fs::canonicalize(conftest_path).unwrap_or_else(|_| conftest_path.to_path_buf());

    let Ok(sys_modules) = py.import("sys").and_then(|s| s.getattr("modules")) else {
        return (Vec::new(), Vec::new());
    };
    // Find the conftest module by matching __file__: the exact path first,
    // then (only among modules whose file is a conftest.py) the resolved
    // one — canonicalizing every module's file per conftest made this a
    // realpath per module per conftest.
    let module = {
        let mut files: Vec<(Bound<'_, PyAny>, String)> = Vec::new();
        if let Ok(values) = sys_modules.call_method0("values") {
            for m in values.try_iter().into_iter().flatten().flatten() {
                if let Ok(file_attr) = m.getattr("__file__")
                    && let Ok(file_str) = file_attr.extract::<String>()
                {
                    files.push((m, file_str));
                }
            }
        }
        let exact = files
            .iter()
            .position(|(_, file)| file == conftest_str.as_ref());
        let found = exact
            .or_else(|| {
                files.iter().position(|(_, file)| {
                    Path::new(file).file_name() == conftest_path.file_name()
                        && std::fs::canonicalize(file)
                            .is_ok_and(|canon| canon == conftest_canonical)
                })
            })
            .map(|index| files.swap_remove(index).0);
        match found {
            Some(m) => m,
            None => return (Vec::new(), Vec::new()),
        }
    };

    let mut paths = Vec::new();
    let mut globs = Vec::new();

    // collect_ignore: list of path-like objects, resolved relative to conftest_dir
    if let Ok(ignore_list) = module.getattr("collect_ignore")
        && let Ok(iter) = ignore_list.try_iter()
    {
        for item in iter.flatten() {
            // os.fspath converts PathLike → str/bytes; fallback to str()
            let path_str: Option<String> = py
                .import("os")
                .and_then(|os| os.getattr("fspath"))
                .and_then(|fsp| fsp.call1((&item,)))
                .and_then(|s| s.extract::<String>())
                .or_else(|_| item.str().and_then(|s| s.extract::<String>()))
                .ok();
            if let Some(s) = path_str {
                let abs = conftest_dir.join(&s);
                paths.push(abs);
            }
        }
    }

    // collect_ignore_glob: list of glob pattern strings
    if let Ok(glob_list) = module.getattr("collect_ignore_glob")
        && let Ok(iter) = glob_list.try_iter()
    {
        for item in iter.flatten() {
            if let Ok(s) = item.str().and_then(|s| s.extract::<String>()) {
                globs.push(s);
            }
        }
    }

    (paths, globs)
}

/// Call pytest_ignore_collect for a path; returns true if the path should be
/// ignored. Only calls hooks whose baseid is a prefix of the path (conftests
/// only ignore paths within their subtree).
/// Check whether a path should be ignored by pytest_ignore_collect hooks.
///
/// Returns:
/// - `None` = do not ignore
/// - `Some(None)` = ignore silently (hook returned truthy)
/// - `Some(Some(reason))` = ignore and emit a skip report (hook raised Skipped)
pub fn call_ignore_collect_hooks(
    py: Python<'_>,
    hooks: &[crate::session::PyHook],
    path: &Path,
    rootdir: &Path,
) -> Option<Option<String>> {
    let ignore_hooks: Vec<&crate::session::PyHook> = hooks
        .iter()
        .filter(|h| h.name == "pytest_ignore_collect")
        .collect();
    if ignore_hooks.is_empty() {
        return None;
    }
    let pathlib = match py.import("pathlib").and_then(|m| m.getattr("Path")) {
        Ok(p) => p,
        Err(_) => return None,
    };
    let py_path = match pathlib.call1((path.to_string_lossy().as_ref(),)) {
        Ok(p) => p,
        Err(_) => return None,
    };
    // Build a minimal config proxy for the hook parameter
    let config = crate::python::proxies::existing_py_config(py).map(|c| c.into_bound(py));
    for hook in &ignore_hooks {
        // Only apply hooks from conftests whose baseid is relevant to this path
        // (baseid is "" for root conftest, "subdir" for subdir conftest).
        let hook_dir = if hook.baseid.is_empty() {
            rootdir.to_path_buf()
        } else {
            rootdir.join(&hook.baseid)
        };
        if !path.starts_with(&hook_dir) {
            continue;
        }
        let result = call_py_hook_raw(
            py,
            &hook.func,
            &[
                ("collection_path", py_path.clone().unbind()),
                (
                    "config",
                    config
                        .as_ref()
                        .map(|c| c.clone().unbind())
                        .unwrap_or_else(|| py.None()),
                ),
                ("path", py_path.clone().unbind()),
            ],
        );
        match result {
            Ok(result) => {
                if result.bind(py).is_truthy().unwrap_or(false) {
                    return Some(None);
                }
            }
            // pytest.skip() in pytest_ignore_collect: ignore the path and emit a skip report
            Err(ref err)
                if err
                    .get_type(py)
                    .name()
                    .map(|n| n == "Skipped")
                    .unwrap_or(false) =>
            {
                let reason = err
                    .value(py)
                    .getattr("msg")
                    .and_then(|m| m.extract::<String>())
                    .unwrap_or_else(|_| "Skipped".to_string());
                return Some(Some(reason));
            }
            Err(_) => {}
        }
    }
    None
}
