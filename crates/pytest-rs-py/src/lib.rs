//! `pytest_rs._engine`: the runner as an extension module of the user's
//! `python`. See python/pytest_rs/__main__.py for the entry point.

use pytest_rs_core::pyo3::prelude::*;

/// Run the session for `argv` and end the process with its exit code; never
/// returns normally. `python` is `sys.executable`, used to start the runner
/// again (spawned `-n` workers, `--looponfail`, pytester subprocess runs).
#[pyfunction]
#[pyo3(crate = "pytest_rs_core::pyo3")]
fn main(py: Python<'_>, argv: Vec<String>, python: std::path::PathBuf) -> PyResult<()> {
    pytest_rs_core::runner_exe::register_host_python(python);
    let code = py.detach(|| pytest_rs::run(argv));
    pytest_rs::exit(code)
}

#[pymodule]
#[pyo3(crate = "pytest_rs_core::pyo3")]
fn _engine(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(main, m)?)
}
