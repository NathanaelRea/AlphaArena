//! PyO3 glue (protocol section 5.1, feature `python`). A game crate defines its extension module with
//! one line, `aa_sim::python_module!(MyGame, _native);`, which expands to the module function
//! `_native` (so maturin's `module-name` must end in `._native`), a `schema()` function, a
//! `PROTOCOL_VERSION` constant and the `Simulator` class. The functions here do the work.
//!
//! Arrays must have exactly the protocol's dtypes and be C-contiguous; outputs are written in place.
//! Batched calls release the GIL.

pub use numpy;
pub use pyo3;

use numpy::{PyReadonlyArray1, PyReadwriteArray1, PyReadwriteArrayDyn, PyUntypedArrayMethods};
use pyo3::exceptions::{PyKeyError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};

use crate::frame::{RawBuffers, RawEntity};
use crate::sim::Sim;
use crate::{Game, spec::try_spec};

pub fn err(m: String) -> PyErr {
    PyValueError::new_err(m)
}

fn slice<'a, T>(r: Result<&'a [T], numpy::AsSliceError>, what: &str) -> PyResult<&'a [T]> {
    r.map_err(|_| err(format!("{what} must be C-contiguous")))
}

fn slice_mut<'a, T>(r: Result<&'a mut [T], numpy::AsSliceError>, what: &str) -> PyResult<&'a mut [T]> {
    r.map_err(|_| err(format!("{what} must be C-contiguous")))
}

fn env_id(env_id: i64) -> PyResult<i32> {
    i32::try_from(env_id).map_err(|_| err(format!("env id {env_id} out of range")))
}

pub fn schema<G: Game>() -> PyResult<String> {
    Ok(try_spec::<G>().map_err(err)?.json.clone())
}

pub fn new<G: Game>(n_envs: i64, options: &str) -> PyResult<Sim<G>> {
    Sim::new(n_envs, options).map_err(err)
}

pub fn reset_many<G: Game>(
    sim: &mut Sim<G>,
    py: Python<'_>,
    env_ids: PyReadonlyArray1<i32>,
    seeds: PyReadonlyArray1<u64>,
    settings: &str,
) -> PyResult<()> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    let seeds = slice(seeds.as_slice(), "seeds")?;
    py.detach(|| sim.reset_many(ids, seeds, settings)).map_err(err)
}

/// One output array of `step_many`, checked to have exactly `shape`.
fn shaped<'a, T: numpy::Element>(
    a: &'a mut PyReadwriteArrayDyn<'_, T>,
    shape: &[usize],
    what: &str,
) -> PyResult<&'a mut [T]> {
    if a.shape() != shape {
        return Err(err(format!("{what} has shape {:?}, expected {shape:?}", a.shape())));
    }
    slice_mut(a.as_slice_mut(), what)
}

#[allow(clippy::too_many_arguments)]
pub fn step_many<G: Game>(
    sim: &mut Sim<G>,
    py: Python<'_>,
    env_ids: PyReadonlyArray1<i32>,
    actions: PyReadonlyArray1<i32>,
    mut done: PyReadwriteArray1<u8>,
    mut status: PyReadwriteArray1<i8>,
    mut scores: PyReadwriteArrayDyn<f32>,
    mut scalars: PyReadwriteArrayDyn<f32>,
) -> PyResult<()> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    let acts = slice(actions.as_slice(), "actions")?;
    let (n, p, k) = (ids.len(), sim.spec().max_players, sim.spec().n_scalars());
    let done = slice_mut(done.as_slice_mut(), "done")?;
    let status = slice_mut(status.as_slice_mut(), "status")?;
    let scores = shaped(&mut scores, &[n, p], "scores")?;
    let scalars = shaped(&mut scalars, &[n, p, k], "scalars")?;
    py.detach(|| sim.step_many(ids, acts, done, status, scores, scalars)).map_err(err)
}

/// One array of the `encode_into` dict, checked against the schema's shape.
fn buffer<'py, T: numpy::Element>(
    d: &Bound<'py, PyDict>,
    key: &str,
    n: usize,
    row_shape: &[usize],
) -> PyResult<PyReadwriteArrayDyn<'py, T>> {
    let obj = d.get_item(key)?.ok_or_else(|| PyKeyError::new_err(format!("buffers has no {key:?}")))?;
    let a: PyReadwriteArrayDyn<'py, T> = obj
        .extract()
        .map_err(|e| err(format!("buffers[{key:?}] must be a writeable {} array: {e}", std::any::type_name::<T>())))?;
    let shape = a.shape();
    if shape.len() != row_shape.len() + 1 || shape[1..] != *row_shape || shape[0] < n {
        return Err(err(format!("buffers[{key:?}] has shape {shape:?}, expected [>= {n}] + {row_shape:?}")));
    }
    if !a.is_c_contiguous() {
        return Err(err(format!("buffers[{key:?}] must be C-contiguous")));
    }
    Ok(a)
}

pub fn encode_into<G: Game>(
    sim: &Sim<G>,
    py: Python<'_>,
    env_ids: PyReadonlyArray1<i32>,
    buffers: &Bound<'_, PyDict>,
) -> PyResult<()> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    sim.check_ids(ids).map_err(err)?;
    let (n, spec) = (ids.len(), sim.spec());
    let (a, s, g) = (spec.max_actions, spec.n_slots, spec.n_action_fields());
    let mut ints: Vec<PyReadwriteArrayDyn<i32>> = vec![buffer(buffers, "to_play", n, &[])?];
    let mut floats: Vec<PyReadwriteArrayDyn<f32>> = Vec::new();
    for t in &spec.entity_types {
        ints.push(buffer(buffers, &format!("{}.count", t.name), n, &[])?);
        ints.push(buffer(buffers, &format!("{}.ids", t.name), n, &[t.capacity])?);
        floats.push(buffer(buffers, &format!("{}.fields", t.name), n, &[t.capacity, t.n_fields()])?);
    }
    ints.push(buffer(buffers, "actions.count", n, &[])?);
    ints.push(buffer(buffers, "actions.type", n, &[a])?);
    ints.push(buffer(buffers, "actions.id", n, &[a])?);
    ints.push(buffer(buffers, "actions.slots", n, &[a, s])?);
    floats.push(buffer(buffers, "actions.fields", n, &[a, g])?);
    let ip: Vec<*mut i32> = ints
        .iter_mut()
        .map(|x| x.as_slice_mut().map(|s| s.as_mut_ptr()))
        .collect::<Result<_, _>>()
        .map_err(|_| err("buffers must be C-contiguous".into()))?;
    let fp: Vec<*mut f32> = floats
        .iter_mut()
        .map(|x| x.as_slice_mut().map(|s| s.as_mut_ptr()))
        .collect::<Result<_, _>>()
        .map_err(|_| err("buffers must be C-contiguous".into()))?;
    let nt = spec.entity_types.len();
    let raw = RawBuffers {
        to_play: ip[0],
        entities: (0..nt).map(|t| RawEntity { count: ip[1 + 2 * t], ids: ip[2 + 2 * t], fields: fp[t] }).collect(),
        action_count: ip[1 + 2 * nt],
        action_type: ip[2 + 2 * nt],
        action_id: ip[3 + 2 * nt],
        action_slots: ip[4 + 2 * nt],
        action_fields: fp[nt],
    };
    // SAFETY: every array was checked above to be C-contiguous with >= n rows of the schema's shape, and
    // stays borrowed (read-write) until this call returns.
    py.detach(|| unsafe { sim.encode_into(ids, &raw) }).map_err(err)
}

pub fn encode_frames<'py, G: Game>(
    sim: &Sim<G>,
    py: Python<'py>,
    env_ids: PyReadonlyArray1<i32>,
) -> PyResult<Bound<'py, PyBytes>> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    let data = py.detach(|| sim.encode_frames(ids)).map_err(err)?;
    Ok(PyBytes::new(py, &data))
}

pub fn encode_json<G: Game>(sim: &Sim<G>, py: Python<'_>, env_ids: PyReadonlyArray1<i32>) -> PyResult<String> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    py.detach(|| sim.encode_json(ids)).map_err(err)
}

pub fn last_error<G: Game>(sim: &Sim<G>, id: i64) -> PyResult<Option<String>> {
    sim.last_error(env_id(id)?).map_err(err)
}

pub fn snapshot_many<G: Game>(
    sim: &mut Sim<G>,
    py: Python<'_>,
    env_ids: PyReadonlyArray1<i32>,
    mut handles: PyReadwriteArray1<u64>,
) -> PyResult<()> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    let h = slice_mut(handles.as_slice_mut(), "handles")?;
    py.detach(|| sim.snapshot_many(ids, h)).map_err(err)
}

pub fn restore_many<G: Game>(
    sim: &mut Sim<G>,
    py: Python<'_>,
    env_ids: PyReadonlyArray1<i32>,
    handles: PyReadonlyArray1<u64>,
) -> PyResult<()> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    let h = slice(handles.as_slice(), "handles")?;
    py.detach(|| sim.restore_many(ids, h)).map_err(err)
}

pub fn release_many<G: Game>(sim: &mut Sim<G>, handles: PyReadonlyArray1<u64>) -> PyResult<()> {
    sim.release_many(slice(handles.as_slice(), "handles")?).map_err(err)
}

pub fn reference_actions<G: Game>(
    sim: &mut Sim<G>,
    py: Python<'_>,
    env_ids: PyReadonlyArray1<i32>,
    mut out: PyReadwriteArray1<i32>,
) -> PyResult<()> {
    let ids = slice(env_ids.as_slice(), "env_ids")?;
    let o = slice_mut(out.as_slice_mut(), "out")?;
    py.detach(|| sim.reference_actions(ids, o)).map_err(err)
}

pub fn describe<G: Game>(sim: &Sim<G>, id: i64) -> PyResult<String> {
    sim.describe(env_id(id)?).map_err(err)
}

/// Defines the Python extension module `$module` (protocol section 5.1) for game type `$game`: the
/// module function, `schema()`, `PROTOCOL_VERSION` and the class `Simulator`. Invoke it once, at the
/// root of the game crate, behind the game's `python` feature. The game crate must depend on this
/// crate under the name `aa_sim`.
#[macro_export]
macro_rules! python_module {
    ($game:ty, $module:ident) => {
        /// Many games side by side, addressed by env id (AlphaArena protocol section 5.1).
        #[$crate::python::pyo3::pyclass(name = "Simulator")]
        #[pyo3(crate = "aa_sim::python::pyo3")]
        pub struct __AaSimulator {
            sim: $crate::Sim<$game>,
        }

        #[$crate::python::pyo3::pymethods]
        #[pyo3(crate = "aa_sim::python::pyo3")]
        impl __AaSimulator {
            #[new]
            #[pyo3(signature = (n_envs, options = "{}"))]
            fn new(n_envs: i64, options: &str) -> $crate::python::pyo3::PyResult<Self> {
                Ok(__AaSimulator { sim: $crate::python::new::<$game>(n_envs, options)? })
            }

            fn schema(&self) -> String {
                self.sim.spec().json.clone()
            }

            #[getter]
            fn n_envs(&self) -> usize {
                self.sim.n_envs()
            }

            #[pyo3(signature = (env_ids, seeds, settings = "{}"))]
            fn reset_many(
                &mut self,
                py: $crate::python::pyo3::Python<'_>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
                seeds: $crate::python::numpy::PyReadonlyArray1<u64>,
                settings: &str,
            ) -> $crate::python::pyo3::PyResult<()> {
                $crate::python::reset_many(&mut self.sim, py, env_ids, seeds, settings)
            }

            #[allow(clippy::too_many_arguments)]
            fn step_many(
                &mut self,
                py: $crate::python::pyo3::Python<'_>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
                actions: $crate::python::numpy::PyReadonlyArray1<i32>,
                done: $crate::python::numpy::PyReadwriteArray1<u8>,
                status: $crate::python::numpy::PyReadwriteArray1<i8>,
                scores: $crate::python::numpy::PyReadwriteArrayDyn<f32>,
                scalars: $crate::python::numpy::PyReadwriteArrayDyn<f32>,
            ) -> $crate::python::pyo3::PyResult<()> {
                $crate::python::step_many(&mut self.sim, py, env_ids, actions, done, status, scores, scalars)
            }

            fn encode_into(
                &self,
                py: $crate::python::pyo3::Python<'_>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
                buffers: &$crate::python::pyo3::Bound<'_, $crate::python::pyo3::types::PyDict>,
            ) -> $crate::python::pyo3::PyResult<()> {
                $crate::python::encode_into(&self.sim, py, env_ids, buffers)
            }

            fn encode_frames<'py>(
                &self,
                py: $crate::python::pyo3::Python<'py>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
            ) -> $crate::python::pyo3::PyResult<$crate::python::pyo3::Bound<'py, $crate::python::pyo3::types::PyBytes>>
            {
                $crate::python::encode_frames(&self.sim, py, env_ids)
            }

            fn encode_json(
                &self,
                py: $crate::python::pyo3::Python<'_>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
            ) -> $crate::python::pyo3::PyResult<String> {
                $crate::python::encode_json(&self.sim, py, env_ids)
            }

            fn last_error(&self, env_id: i64) -> $crate::python::pyo3::PyResult<Option<String>> {
                $crate::python::last_error(&self.sim, env_id)
            }

            fn snapshot_many(
                &mut self,
                py: $crate::python::pyo3::Python<'_>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
                handles: $crate::python::numpy::PyReadwriteArray1<u64>,
            ) -> $crate::python::pyo3::PyResult<()> {
                $crate::python::snapshot_many(&mut self.sim, py, env_ids, handles)
            }

            fn restore_many(
                &mut self,
                py: $crate::python::pyo3::Python<'_>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
                handles: $crate::python::numpy::PyReadonlyArray1<u64>,
            ) -> $crate::python::pyo3::PyResult<()> {
                $crate::python::restore_many(&mut self.sim, py, env_ids, handles)
            }

            fn release_many(
                &mut self,
                handles: $crate::python::numpy::PyReadonlyArray1<u64>,
            ) -> $crate::python::pyo3::PyResult<()> {
                $crate::python::release_many(&mut self.sim, handles)
            }

            fn reference_actions(
                &mut self,
                py: $crate::python::pyo3::Python<'_>,
                env_ids: $crate::python::numpy::PyReadonlyArray1<i32>,
                out: $crate::python::numpy::PyReadwriteArray1<i32>,
            ) -> $crate::python::pyo3::PyResult<()> {
                $crate::python::reference_actions(&mut self.sim, py, env_ids, out)
            }

            fn describe(&self, env_id: i64) -> $crate::python::pyo3::PyResult<String> {
                $crate::python::describe(&self.sim, env_id)
            }
        }

        /// The game's schema as JSON (protocol section 2).
        #[$crate::python::pyo3::pyfunction]
        #[pyo3(crate = "aa_sim::python::pyo3", name = "schema")]
        fn __aa_schema() -> $crate::python::pyo3::PyResult<String> {
            $crate::python::schema::<$game>()
        }

        #[$crate::python::pyo3::pymodule]
        #[pyo3(crate = "aa_sim::python::pyo3")]
        fn $module(
            m: &$crate::python::pyo3::Bound<'_, $crate::python::pyo3::types::PyModule>,
        ) -> $crate::python::pyo3::PyResult<()> {
            use $crate::python::pyo3::types::PyModuleMethods as _;
            m.add("PROTOCOL_VERSION", $crate::PROTOCOL_VERSION)?;
            m.add_function($crate::python::pyo3::wrap_pyfunction!(__aa_schema, m)?)?;
            m.add_class::<__AaSimulator>()?;
            Ok(())
        }
    };
}
