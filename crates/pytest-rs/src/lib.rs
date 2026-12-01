//! The runner's entry, shared by the `pytest-rs-bin` executable (which
//! embeds libpython) and the `pytest_rs._engine` extension module (loaded
//! by the user's own `python`, see crates/pytest-rs-py).

use pytest_rs_core::pyo3::Python;
use pytest_rs_core::pyo3::types::PyAnyMethods;
use pytest_rs_core::{Config, Engine, OptionParser, Plugin};

// Feature-gated pushes; vec![] cannot hold cfg'd elements.
#[allow(clippy::vec_init_then_push)]
pub fn build_plugins() -> Vec<Box<dyn Plugin>> {
    let mut plugins: Vec<Box<dyn Plugin>> = Vec::new();
    #[cfg(feature = "asyncio")]
    plugins.push(Box::new(pytest_rs_asyncio::AsyncioPlugin::new()));
    #[cfg(feature = "anyio")]
    plugins.push(Box::new(pytest_rs_anyio::AnyioPlugin::new()));
    #[cfg(feature = "mock")]
    plugins.push(Box::new(pytest_rs_mock::MockPlugin::new()));
    #[cfg(feature = "cov")]
    plugins.push(Box::new(pytest_rs_cov::CovPlugin::new()));
    #[cfg(feature = "benchmark")]
    plugins.push(Box::new(pytest_rs_benchmark::BenchmarkPlugin::new()));
    // Native plugins fire in this order. Affected-test selection runs
    // before pytest-split's hooks, so the split divides the selected set;
    // and after the other plugins' pytest_configure, so their setup (e.g.
    // benchmark's machine info, which starts a subprocess) is not recorded
    // as part of every test's dependencies.
    #[cfg(feature = "affected")]
    plugins.push(Box::new(pytest_rs_affected::AffectedPlugin::new()));
    #[cfg(feature = "split")]
    plugins.push(Box::new(pytest_rs_split::SplitPlugin::new()));
    plugins
}

/// `--affected-merge A B ... --affected-data OUT`: no session, no tests.
#[cfg(feature = "affected")]
fn affected_merge(config: &Config) -> i32 {
    let Some(output) = config.get_value("affected-data") else {
        eprintln!("ERROR: --affected-merge needs --affected-data OUT\n");
        return pytest_rs_core::report::exit_code::USAGE_ERROR;
    };
    let inputs: Vec<std::path::PathBuf> = config
        .paths
        .iter()
        .map(|path| config.invocation_dir.join(path))
        .collect();
    match pytest_rs_affected::merge_files(&inputs, &config.invocation_dir.join(output)) {
        Ok(summary) => {
            println!("{summary}");
            pytest_rs_core::report::exit_code::OK
        }
        Err(message) => {
            eprintln!("ERROR: {message}\n");
            pytest_rs_core::report::exit_code::USAGE_ERROR
        }
    }
}

/// Run the whole session for `argv` (argv[0] is the program name) on an
/// already-initialized interpreter and return the exit code. Early exits
/// (`--help`, usage errors, `--looponfail`, `--affected-merge`) that used to
/// call `std::process::exit` directly return their code here instead; the
/// caller ends the process through [`exit`].
///
/// A closed stdout (`pytest-rs ... | head`) ends the run with exit status 1
/// and nothing on stderr, as `pytest` does (see
/// `pytest_rs_core::stdout_closed`).
pub fn run(argv: Vec<String>) -> i32 {
    use pytest_rs_core::stdout_closed;
    stdout_closed::install_hook();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_session(argv))) {
        Ok(code) => code,
        Err(payload) if stdout_closed::is_stop(payload.as_ref()) => stdout_closed::EXIT_CODE,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

fn run_session(argv: Vec<String>) -> i32 {
    // In-process nested runs (pytester inline_run) build a fresh plugin set
    // through this factory; the concrete (feature-gated) set lives here.
    pytest_rs_core::register_plugin_factory(build_plugins);
    let mut plugins = build_plugins();

    let mut parser = OptionParser::default();
    for plugin in &plugins {
        plugin.pytest_addoption(&mut parser);
    }

    let config = match Config::from_args(parser, argv.clone()) {
        Ok(config) => config,
        Err(message) if message.starts_with(pytest_rs_core::EXIT_ZERO_SENTINEL) => {
            print!("{}", &message[pytest_rs_core::EXIT_ZERO_SENTINEL.len()..]);
            return 0;
        }
        Err(message) => {
            eprintln!("ERROR: {message}\n");
            return pytest_rs_core::report::exit_code::USAGE_ERROR;
        }
    };

    #[cfg(feature = "affected")]
    if config.get_flag("affected-merge") {
        return affected_merge(&config);
    }

    #[cfg(feature = "xdist")]
    if config.get_flag("looponfail") {
        if config.get_flag("pdb") {
            eprintln!("ERROR: --pdb is incompatible with --looponfail.\n");
            return pytest_rs_core::report::exit_code::USAGE_ERROR;
        }
        return pytest_rs_core::looponfail::run(&config, &argv);
    }

    // `-p no:NAME` disables a bundled plugin at runtime (pytest semantics);
    // both the short name (no:cov) and the distribution-style name
    // (no:pytest_cov / no:pytest-cov) are accepted. The PYTEST_RS_DISABLE_PLUGINS
    // env var disables the same way but survives into nested pytester runs
    // (see pytest_rs_core::plugin_is_disabled).
    plugins
        .retain(|plugin| !pytest_rs_core::plugin_is_disabled(plugin.name(), &config.plugin_opts));

    let mut engine = Engine::new(plugins, config);
    Python::attach(|py| engine.run(py))
}

/// End the process with `code` the way the runner always has.
///
/// Run Python shutdown hooks in the same order CPython does during
/// Py_Finalize: threading._shutdown() first (runs threading._register_atexit
/// callbacks — e.g. loky's _python_exit which terminates joblib worker
/// processes), then atexit._run_exitfuncs() (coverage writes its data here,
/// multiprocessing.util._exit_function joins child processes, etc.). Calling
/// them in the wrong order (or skipping threading._shutdown) causes
/// multiprocessing.util._exit_function to block for minutes on os.waitpid
/// waiting for workers that were never told to exit.
///
/// After that, flush the Python streams, then terminate with libc::_exit.
/// We deliberately skip C-level atexit / C++ static destructors: some native
/// extension modules (e.g. duckdb) crash in those destructors under our
/// embedded interpreter, which never runs Py_Finalize. _exit avoids them and
/// the OS reclaims the process anyway. std::process::exit would run them and
/// segfault.
// libc::_exit below is the one unsafe call; see the comment at the exit site.
#[allow(unsafe_code)]
pub fn exit(code: i32) -> ! {
    Python::attach(|py| {
        if let Ok(m) = py.import("threading") {
            let _ = m.call_method0("_shutdown");
        }
        if let Ok(m) = py.import("atexit") {
            let _ = m.call_method0("_run_exitfuncs");
        }
        if let Ok(sys) = py.import("sys") {
            for stream in ["stdout", "stderr"] {
                if let Ok(s) = sys.getattr(stream) {
                    let _ = s.call_method0("flush");
                }
            }
        }
    });
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // SAFETY: _exit just terminates the process; it is async-signal-safe and
    // takes no action that can be unsound here.
    unsafe { libc::_exit(code) }
}

#[cfg(test)]
mod tests {
    use super::build_plugins;

    /// `--affected` starts recording in its pytest_configure: a native
    /// plugin configured after it must not start subprocesses there (that
    /// would make every test's dependencies incomplete). Only pytest-split
    /// follows it, and it must, so the split divides the selected tests.
    #[test]
    #[cfg(all(feature = "affected", feature = "split"))]
    fn affected_is_registered_right_before_split_and_split_is_last() {
        let names: Vec<String> = build_plugins()
            .iter()
            .map(|plugin| plugin.name().to_string())
            .collect();
        let n = names.len();
        assert_eq!(&names[n - 2..], ["affected", "split"], "{names:?}");
    }
}
