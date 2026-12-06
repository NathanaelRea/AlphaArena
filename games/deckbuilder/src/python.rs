//! The Python extension module `aa_deckbuilder._native` (protocol section 5.1). Arrays must have exactly
//! the protocol's dtypes and be C-contiguous; outputs are written in place. Batched calls release the GIL.

use numpy::{PyReadonlyArray1, PyReadwriteArray1, PyReadwriteArray2, PyReadwriteArrayDyn, PyUntypedArrayMethods};
use pyo3::exceptions::{PyKeyError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};

use crate::encode::{RawBuffers, RawEntity};
use crate::game::{MAX_ACTIONS, N_ACTION_FIELDS, N_SCALARS, N_SLOTS};
use crate::schema::{CAPS, N_FIELDS, N_TYPES, TYPE_NAMES, schema_json};
use crate::sim::Sim;

fn err(m: String) -> PyErr {
    PyValueError::new_err(m)
}

fn contiguous<'a, T>(r: Result<&'a [T], numpy::AsSliceError>, what: &str) -> PyResult<&'a [T]> {
    r.map_err(|_| PyValueError::new_err(format!("{what} must be C-contiguous")))
}

/// The game's schema as JSON (protocol section 2).
#[pyfunction]
fn schema() -> String {
    schema_json()
}

/// Many deckbuilder games side by side, addressed by env id.
#[pyclass(module = "aa_deckbuilder._native")]
struct Simulator {
    sim: Sim,
}

/// One buffer array from the `encode_into` dict, checked against the schema's shape.
fn buffer<'py, T: numpy::Element>(
    d: &Bound<'py, PyDict>,
    key: &str,
    n: usize,
    row_shape: &[usize],
) -> PyResult<PyReadwriteArrayDyn<'py, T>> {
    let obj = d.get_item(key)?.ok_or_else(|| PyKeyError::new_err(format!("buffers has no {key:?}")))?;
    let a: PyReadwriteArrayDyn<'py, T> = obj.extract().map_err(|e| {
        PyValueError::new_err(format!("buffers[{key:?}] must be a writeable {} array: {e}", std::any::type_name::<T>()))
    })?;
    let shape = a.shape();
    if shape.len() != row_shape.len() + 1 || shape[1..] != *row_shape || shape[0] < n {
        return Err(PyValueError::new_err(format!(
            "buffers[{key:?}] has shape {shape:?}, expected [>= {n}] + {row_shape:?}"
        )));
    }
    if !a.is_c_contiguous() {
        return Err(PyValueError::new_err(format!("buffers[{key:?}] must be C-contiguous")));
    }
    Ok(a)
}

#[pymethods]
impl Simulator {
    #[new]
    #[pyo3(signature = (n_envs, options = "{}"))]
    fn new(n_envs: i64, options: &str) -> PyResult<Self> {
        Ok(Simulator { sim: Sim::new(n_envs, options).map_err(err)? })
    }

    fn schema(&self) -> String {
        schema_json()
    }

    #[getter]
    fn n_envs(&self) -> usize {
        self.sim.n_envs()
    }

    #[pyo3(signature = (env_ids, seeds, settings = "{}"))]
    fn reset_many(
        &mut self,
        py: Python<'_>,
        env_ids: PyReadonlyArray1<i32>,
        seeds: PyReadonlyArray1<u64>,
        settings: &str,
    ) -> PyResult<()> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        let seeds = contiguous(seeds.as_slice(), "seeds")?;
        let sim = &mut self.sim;
        py.detach(|| sim.reset_many(ids, seeds, settings)).map_err(err)
    }

    fn step_many(
        &mut self,
        py: Python<'_>,
        env_ids: PyReadonlyArray1<i32>,
        actions: PyReadonlyArray1<i32>,
        mut done: PyReadwriteArray1<u8>,
        mut result: PyReadwriteArray1<i8>,
        mut scalars: PyReadwriteArray2<f32>,
    ) -> PyResult<()> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        let acts = contiguous(actions.as_slice(), "actions")?;
        if scalars.shape() != [ids.len(), N_SCALARS] {
            return Err(err(format!("scalars has shape {:?}, expected [{}, {N_SCALARS}]", scalars.shape(), ids.len())));
        }
        let done = done.as_slice_mut().map_err(|_| err("done must be C-contiguous".into()))?;
        let result = result.as_slice_mut().map_err(|_| err("result must be C-contiguous".into()))?;
        let scalars = scalars.as_slice_mut().map_err(|_| err("scalars must be C-contiguous".into()))?;
        let sim = &mut self.sim;
        py.detach(|| sim.step_many(ids, acts, done, result, scalars)).map_err(err)
    }

    fn encode_into(&self, py: Python<'_>, env_ids: PyReadonlyArray1<i32>, buffers: &Bound<'_, PyDict>) -> PyResult<()> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        self.sim.check_ids(ids).map_err(err)?;
        let n = ids.len();
        let mut ints: Vec<PyReadwriteArrayDyn<i32>> = Vec::new();
        let mut floats: Vec<PyReadwriteArrayDyn<f32>> = Vec::new();
        for t in 0..N_TYPES {
            let name = TYPE_NAMES[t];
            ints.push(buffer(buffers, &format!("{name}.count"), n, &[])?);
            ints.push(buffer(buffers, &format!("{name}.ids"), n, &[CAPS[t]])?);
            floats.push(buffer(buffers, &format!("{name}.fields"), n, &[CAPS[t], N_FIELDS[t]])?);
        }
        ints.push(buffer(buffers, "actions.count", n, &[])?);
        ints.push(buffer(buffers, "actions.type", n, &[MAX_ACTIONS])?);
        ints.push(buffer(buffers, "actions.id", n, &[MAX_ACTIONS])?);
        ints.push(buffer(buffers, "actions.slots", n, &[MAX_ACTIONS, N_SLOTS])?);
        floats.push(buffer(buffers, "actions.fields", n, &[MAX_ACTIONS, N_ACTION_FIELDS])?);
        let ip: Vec<*mut i32> = ints
            .iter_mut()
            .map(|a| a.as_slice_mut().map(|s| s.as_mut_ptr()))
            .collect::<Result<_, _>>()
            .map_err(|_| err("buffers must be C-contiguous".into()))?;
        let fp: Vec<*mut f32> = floats
            .iter_mut()
            .map(|a| a.as_slice_mut().map(|s| s.as_mut_ptr()))
            .collect::<Result<_, _>>()
            .map_err(|_| err("buffers must be C-contiguous".into()))?;
        let raw = RawBuffers {
            ents: std::array::from_fn(|t| RawEntity { count: ip[2 * t], ids: ip[2 * t + 1], fields: fp[t] }),
            a_count: ip[2 * N_TYPES],
            a_type: ip[2 * N_TYPES + 1],
            a_id: ip[2 * N_TYPES + 2],
            a_slots: ip[2 * N_TYPES + 3],
            a_fields: fp[N_TYPES],
        };
        let sim = &self.sim;
        // SAFETY: every array was checked above to be C-contiguous with >= n rows of the schema's shape,
        // and stays borrowed (read-write) until this call returns.
        py.detach(|| unsafe { sim.encode_into(ids, &raw) }).map_err(err)
    }

    fn encode_frames<'py>(&self, py: Python<'py>, env_ids: PyReadonlyArray1<i32>) -> PyResult<Bound<'py, PyBytes>> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        let sim = &self.sim;
        let data = py.detach(|| sim.encode_frames(ids)).map_err(err)?;
        Ok(PyBytes::new(py, &data))
    }

    fn encode_json(&self, py: Python<'_>, env_ids: PyReadonlyArray1<i32>) -> PyResult<String> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        let sim = &self.sim;
        py.detach(|| sim.encode_json(ids)).map_err(err)
    }

    fn last_error(&self, env_id: i64) -> PyResult<Option<String>> {
        let id = i32::try_from(env_id).map_err(|_| err(format!("env id {env_id} out of range")))?;
        self.sim.last_error(id).map_err(err)
    }

    fn snapshot_many(
        &mut self,
        py: Python<'_>,
        env_ids: PyReadonlyArray1<i32>,
        mut handles: PyReadwriteArray1<u64>,
    ) -> PyResult<()> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        let h = handles.as_slice_mut().map_err(|_| err("handles must be C-contiguous".into()))?;
        let sim = &mut self.sim;
        py.detach(|| sim.snapshot_many(ids, h)).map_err(err)
    }

    fn restore_many(
        &mut self,
        py: Python<'_>,
        env_ids: PyReadonlyArray1<i32>,
        handles: PyReadonlyArray1<u64>,
    ) -> PyResult<()> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        let h = contiguous(handles.as_slice(), "handles")?;
        let sim = &mut self.sim;
        py.detach(|| sim.restore_many(ids, h)).map_err(err)
    }

    fn release_many(&mut self, handles: PyReadonlyArray1<u64>) -> PyResult<()> {
        let h = contiguous(handles.as_slice(), "handles")?;
        self.sim.release_many(h).map_err(err)
    }

    fn reference_actions(
        &self,
        py: Python<'_>,
        env_ids: PyReadonlyArray1<i32>,
        mut out: PyReadwriteArray1<i32>,
    ) -> PyResult<()> {
        let ids = contiguous(env_ids.as_slice(), "env_ids")?;
        let o = out.as_slice_mut().map_err(|_| err("out must be C-contiguous".into()))?;
        let sim = &self.sim;
        py.detach(|| sim.reference_actions(ids, o)).map_err(err)
    }

    fn describe(&self, env_id: i64) -> PyResult<String> {
        let id = i32::try_from(env_id).map_err(|_| err(format!("env id {env_id} out of range")))?;
        self.sim.describe(id).map_err(err)
    }
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("PROTOCOL_VERSION", crate::schema::PROTOCOL_VERSION)?;
    m.add_function(wrap_pyfunction!(schema, m)?)?;
    m.add_class::<Simulator>()?;
    Ok(())
}
