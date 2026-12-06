use pyo3::prelude::*;

/// Placeholder; the example game is implemented in M2.
#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("PROTOCOL_VERSION", 1)?;
    Ok(())
}
