use std::{collections::BTreeMap, ffi::CString, fmt::Write as _};

use pyo3::{
    create_exception,
    exceptions::{PyException, PyKeyError, PyRuntimeError, PyTypeError, PyValueError},
    prelude::*,
    types::{PyBytes, PyDict, PyList, PyModule, PyString},
};

use predsync_compiler::{generate_python, parse_schema};
use predsync_core::{Decoded, Decoder, DecoderConfig, Encoder, EncoderConfig, FieldOut, Value};
use predsync_schema::{EnumDef, FieldSchema, FieldType, ScalarType, SchemaSet};

create_exception!(predsync, EncodeError, PyException);
create_exception!(predsync, DecodeError, PyException);

fn raise_encode(py: Python<'_>, err: predsync_core::EncodeError) -> PyErr {
    let kind = encode_err_message(err);
    let exc = EncodeError::new_err(kind.clone());
    if let Ok(obj) = exc.value(py).getattr("__class__") {
        let _ = exc.value(py).setattr("kind", kind);
        let _ = obj;
    } else {
        let _ = exc.value(py).setattr("kind", kind);
    }
    exc
}

fn raise_decode(py: Python<'_>, err: predsync_core::DecodeError) -> PyErr {
    let msg = decode_err_message(&err);
    let kind = decode_kind(&err);
    let exc = DecodeError::new_err(msg);
    let _ = exc.value(py).setattr("kind", kind);
    exc
}

fn decode_kind(err: &predsync_core::DecodeError) -> &'static str {
    match err {
        predsync_core::DecodeError::TooShort | predsync_core::DecodeError::Malformed => "Malformed",
        predsync_core::DecodeError::CrcMismatch => "BadCrc",
        predsync_core::DecodeError::UnknownMessage => "UnknownMessageId",
        predsync_core::DecodeError::StaleFrame => "StaleFrame",
    }
}

struct MessageInfo {
    fields: Vec<FieldSchema>,
    enums: BTreeMap<String, EnumDef>,
}

impl MessageInfo {
    fn from_set(set: &SchemaSet, message: usize) -> PyResult<Self> {
        let schema = set
            .messages
            .get(message)
            .ok_or_else(|| PyKeyError::new_err(format!("unknown message index {message}")))?;
        let mut enums = BTreeMap::new();
        for def in &schema.enums {
            enums.insert(def.name.clone(), def.clone());
        }
        Ok(Self {
            fields: schema.fields.clone(),
            enums,
        })
    }
}

#[pyclass(name = "Registry", unsendable)]
struct PyRegistry {
    inner: predsync_core::PredictorRegistry,
}

#[pymethods]
impl PyRegistry {
    #[new]
    fn new() -> Self {
        Self {
            inner: predsync_core::PredictorRegistry::new(),
        }
    }

    fn register_model(
        &mut self,
        py: Python<'_>,
        name: String,
        callable: Py<PyAny>,
    ) -> PyResult<()> {
        let cb = std::sync::Arc::new(callable);
        self.inner.register_model(name, move |_spec, _field| {
            Box::new(PyPredictor {
                cb: cb.clone(),
                state: 0,
                last: None,
            })
        });
        let _ = py;
        Ok(())
    }

    #[pyo3(signature = (name, callable, trace, schema_yaml, *, message=0, field=0))]
    #[allow(clippy::too_many_arguments)]
    fn register_model_checked(
        &mut self,
        py: Python<'_>,
        name: String,
        callable: Py<PyAny>,
        trace: String,
        schema_yaml: String,
        message: usize,
        field: usize,
    ) -> PyResult<()> {
        let set = parse_schema(&schema_yaml)
            .map_err(|e| PyValueError::new_err(e.to_string()))?
            .set;
        let owned_spec = set
            .messages
            .get(message)
            .and_then(|message| message.fields.get(field))
            .ok_or_else(|| PyValueError::new_err("field index out of range"))?;
        let schema = set.as_schema_ref();
        let msg = schema
            .messages
            .as_slice()
            .get(message)
            .ok_or_else(|| PyValueError::new_err("message index out of range"))?;
        let spec = msg
            .fields
            .as_slice()
            .get(field)
            .ok_or_else(|| PyValueError::new_err("field index out of range"))?;
        let finfo = predsync_core::encoder::make_field_info(msg, spec)
            .map_err(|e| PyValueError::new_err(format!("{e:?}")))?;
        let cb = std::sync::Arc::new(callable);
        self.inner
            .register_model_checked(
                name,
                move |_spec, _field| {
                    Box::new(PyPredictor {
                        cb: cb.clone(),
                        state: 0,
                        last: None,
                    })
                },
                &trace,
                owned_spec,
                &finfo,
            )
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        let _ = py;
        Ok(())
    }
}

struct PyPredictor {
    cb: std::sync::Arc<Py<PyAny>>,
    state: u64,
    last: Option<f64>,
}

impl std::fmt::Debug for PyPredictor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PyPredictor")
    }
}

impl predsync_core::predictor::Predictor for PyPredictor {
    fn reset(&mut self) {
        self.last = None;
        self.state = 0;
        Python::attach(|py| {
            let _ = self.cb.call_method1(py, "reset", ());
        });
    }
    fn update(&mut self, t: u64, x: f64) -> Result<(), predsync_core::predictor::PredictorError> {
        self.last = Some(x);
        self.state = self.state.wrapping_add(x.to_bits() ^ t);
        Python::attach(|py| {
            let _ = self.cb.call_method1(py, "update", (t, x));
        });
        Ok(())
    }
    fn predict(&self, t: u64) -> Option<f64> {
        Python::attach(|py| {
            if let Ok(v) = self.cb.call_method1(py, "predict", (t,)) {
                v.extract::<Option<f64>>(py).ok().flatten().or(self.last)
            } else {
                self.last
            }
        })
    }
    fn state_hash(&self) -> u64 {
        Python::attach(|py| {
            if let Ok(v) = self.cb.call_method0(py, "state_hash") {
                v.extract::<u64>(py).ok().unwrap_or(self.state)
            } else {
                self.state
            }
        })
    }
}

#[pyclass(name = "Encoder", unsendable)]
struct PyEncoder {
    schema_yaml: String,
    info: MessageInfo,
    encoder: Encoder<'static>,
    _registry: Option<PyRegistry>,
}

#[pyclass(name = "Decoder", unsendable)]
struct PyDecoder {
    info: MessageInfo,
    decoder: Decoder<'static>,
    _registry: Option<PyRegistry>,
}

#[pyclass(name = "DecodedFrame")]
struct PyDecodedFrame {
    #[pyo3(get)]
    message_index: usize,
    fields: Py<PyAny>,
    #[pyo3(get)]
    missed: u32,
    #[pyo3(get)]
    resynced: bool,
    values: Py<PyAny>,
}

#[pymethods]
impl PyDecodedFrame {
    #[getter]
    fn fields(&self, py: Python<'_>) -> Py<PyAny> {
        self.fields.clone_ref(py)
    }

    fn values(&self, py: Python<'_>) -> Py<PyAny> {
        self.values.clone_ref(py)
    }
}

#[pymethods]
impl PyEncoder {
    #[new]
    #[pyo3(signature = (schema_yaml, *, message=0, tick_ns=1_000_000, max_resets_per_frame=None))]
    fn new(
        schema_yaml: String,
        message: usize,
        tick_ns: u64,
        max_resets_per_frame: Option<u8>,
    ) -> PyResult<Self> {
        let set = parse_schema(&schema_yaml)
            .map_err(|e| PyValueError::new_err(e.to_string()))?
            .set;
        let info = MessageInfo::from_set(&set, message)?;
        let encoder = Encoder::new(
            &set,
            message,
            EncoderConfig {
                tick_ns,
                max_resets_per_frame,
            },
        )
        .map_err(|e| PyValueError::new_err(format!("{e:?}")))?;
        Ok(Self {
            schema_yaml,
            info,
            encoder,
            _registry: None,
        })
    }

    fn encode(
        &mut self,
        py: Python<'_>,
        values: &Bound<'_, PyAny>,
        now_ns: u64,
    ) -> PyResult<Py<PyAny>> {
        let core_values = py_to_values(values, &self.info)?;
        let plan = self
            .encoder
            .plan(&core_values, now_ns)
            .map_err(|e| raise_encode(py, e))?;
        let mut n_predicted = 0u8;
        let mut n_included = 0u8;
        let mut n_refresh = 0u8;
        let mut n_reset = 0u8;
        for presence in &plan.presence {
            match presence {
                predsync_core::Presence::Predicted => n_predicted += 1,
                predsync_core::Presence::Included => n_included += 1,
                predsync_core::Presence::Refresh => n_refresh += 1,
                predsync_core::Presence::Reset => n_reset += 1,
            }
        }
        let mut frame = vec![0u8; plan.len];
        let enc_info = self
            .encoder
            .commit(plan, &mut frame)
            .map_err(|e| raise_encode(py, e))?;
        let info = PyDict::new(py);
        info.set_item("len", enc_info.len)?;
        info.set_item("n_predicted", n_predicted)?;
        info.set_item("n_included", n_included)?;
        info.set_item("n_refresh", n_refresh)?;
        info.set_item("n_reset", n_reset)?;
        info.set_item("bound_applies", enc_info.bound_applies_vec())?;
        Ok((
            PyBytes::new(py, &frame).into_any().unbind(),
            info.into_any().unbind(),
        )
            .into_pyobject(py)?
            .into_any()
            .unbind())
    }

    #[getter]
    fn schema_yaml(&self) -> &str {
        &self.schema_yaml
    }
}

#[pymethods]
impl PyDecoder {
    #[new]
    #[pyo3(signature = (schema_yaml, *, message=0, resync_n=3))]
    fn new(schema_yaml: String, message: usize, resync_n: u8) -> PyResult<Self> {
        let set = parse_schema(&schema_yaml)
            .map_err(|e| PyValueError::new_err(e.to_string()))?
            .set;
        let info = MessageInfo::from_set(&set, message)?;
        let decoder = Decoder::new(&set, DecoderConfig { resync_n })
            .map_err(|e| PyValueError::new_err(format!("{e:?}")))?;
        Ok(Self {
            info,
            decoder,
            _registry: None,
        })
    }

    fn feed(&mut self, py: Python<'_>, frame: &[u8]) -> PyResult<PyDecodedFrame> {
        let decoded = self.decoder.feed(frame).map_err(|e| raise_decode(py, e))?;
        decoded_to_py(py, &self.info, decoded)
    }
}

fn encode_err_message(err: predsync_core::EncodeError) -> String {
    format!("{err:?}")
}

fn decode_err_message(err: &predsync_core::DecodeError) -> String {
    let kind = decode_kind(err);
    let mut msg = kind.to_string();
    let _ = write!(msg, ": {err:?}");
    msg
}

fn decoded_to_py(py: Python<'_>, info: &MessageInfo, decoded: Decoded) -> PyResult<PyDecodedFrame> {
    let mut fields_out = Vec::with_capacity(decoded.fields.len());
    let mut values_out = Vec::with_capacity(decoded.fields.len());
    for (spec, field) in info.fields.iter().zip(decoded.fields.iter()) {
        let (validity, value_obj) = field_out_to_py(py, info, spec, field)?;
        let dict = PyDict::new(py);
        dict.set_item("validity", validity)?;
        dict.set_item("value", value_obj.clone_ref(py))?;
        fields_out.push(dict.into_any().unbind());
        values_out.push(value_obj);
    }
    Ok(PyDecodedFrame {
        message_index: decoded.message_index,
        fields: PyList::new(py, fields_out)?.into_any().unbind(),
        missed: decoded.missed,
        resynced: decoded.resynced,
        values: PyList::new(py, values_out)?.into_any().unbind(),
    })
}

fn field_out_to_py(
    py: Python<'_>,
    info: &MessageInfo,
    spec: &FieldSchema,
    field: &FieldOut,
) -> PyResult<(&'static str, Py<PyAny>)> {
    let (validity, value) = match field.validity {
        predsync_core::Validity::Valid => ("Valid", Some(&field.value)),
        predsync_core::Validity::Predicted => ("Predicted", Some(&field.value)),
        predsync_core::Validity::ReSync => ("ReSync", Some(&field.value)),
        predsync_core::Validity::Unknown => ("Unknown", None),
    };
    let obj = match value {
        Some(v) => core_to_py(py, info, &spec.ty, v)?,
        None => py.None(),
    };
    Ok((validity, obj))
}

fn core_to_py(
    py: Python<'_>,
    info: &MessageInfo,
    ty: &FieldType,
    value: &Value,
) -> PyResult<Py<PyAny>> {
    Ok(match (ty, value) {
        (FieldType::Scalar(s), Value::Scalar(slot)) => scalar_to_py(py, info, s, *slot)?,
        (FieldType::String, Value::Str(s)) => PyString::new(py, s).into_any().unbind(),
        (FieldType::List(elem), Value::List(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(scalar_to_py(py, info, elem, *item)?);
            }
            PyList::new(py, out)?.into_any().unbind()
        }
        _ => return Err(PyTypeError::new_err("core value did not match schema")),
    })
}

fn scalar_to_py(
    py: Python<'_>,
    info: &MessageInfo,
    scalar: &ScalarType,
    slot: predsync_core::Slot,
) -> PyResult<Py<PyAny>> {
    Ok(match scalar {
        ScalarType::Bool => slot
            .as_bool()
            .into_pyobject(py)?
            .to_owned()
            .into_any()
            .unbind(),
        ScalarType::U8 => slot.as_u8().into_pyobject(py)?.into_any().unbind(),
        ScalarType::U16 => slot.as_u16().into_pyobject(py)?.into_any().unbind(),
        ScalarType::U32 => slot.as_u32().into_pyobject(py)?.into_any().unbind(),
        ScalarType::U64 => slot.as_u64().into_pyobject(py)?.into_any().unbind(),
        ScalarType::I8 => slot.as_i8().into_pyobject(py)?.into_any().unbind(),
        ScalarType::I16 => slot.as_i16().into_pyobject(py)?.into_any().unbind(),
        ScalarType::I32 => slot.as_i32().into_pyobject(py)?.into_any().unbind(),
        ScalarType::I64 => slot.as_i64().into_pyobject(py)?.into_any().unbind(),
        ScalarType::F32 => (slot.as_f32() as f64)
            .into_pyobject(py)?
            .into_any()
            .unbind(),
        ScalarType::F64 => slot.as_f64().into_pyobject(py)?.into_any().unbind(),
        ScalarType::Enum(name) => {
            let def = info
                .enums
                .get(name)
                .ok_or_else(|| PyRuntimeError::new_err(format!("unknown enum {name}")))?;
            let idx = slot.as_u64() as usize;
            let variant = def
                .variants
                .get(idx)
                .ok_or_else(|| PyValueError::new_err("invalid enum index"))?;
            PyString::new(py, variant).into_any().unbind()
        }
    })
}

fn py_to_values(values: &Bound<'_, PyAny>, info: &MessageInfo) -> PyResult<Vec<Value>> {
    if let Ok(dict) = values.cast::<PyDict>() {
        let mut out = Vec::with_capacity(info.fields.len());
        for spec in &info.fields {
            let v = dict
                .get_item(&spec.name)?
                .ok_or_else(|| PyKeyError::new_err(format!("missing field {}", spec.name)))?;
            out.push(py_to_value(&v, info, spec)?);
        }
        return Ok(out);
    }
    let seq: Vec<Bound<'_, PyAny>> = values.try_iter()?.collect::<Result<_, _>>()?;
    if seq.len() != info.fields.len() {
        return Err(PyValueError::new_err(format!(
            "expected {} values, got {}",
            info.fields.len(),
            seq.len()
        )));
    }
    seq.iter()
        .zip(&info.fields)
        .map(|(v, spec)| py_to_value(v, info, spec))
        .collect()
}

fn py_to_value(
    value: &Bound<'_, PyAny>,
    info: &MessageInfo,
    spec: &FieldSchema,
) -> PyResult<Value> {
    Ok(match &spec.ty {
        FieldType::Scalar(s) => Value::Scalar(py_to_slot(value, info, s)?),
        FieldType::String => Value::Str(value.extract::<String>()?),
        FieldType::List(elem) => {
            let mut out = Vec::new();
            for item in value.try_iter()? {
                out.push(py_to_slot(&item?, info, elem)?);
            }
            Value::List(out)
        }
    })
}

fn py_to_slot(
    value: &Bound<'_, PyAny>,
    info: &MessageInfo,
    scalar: &ScalarType,
) -> PyResult<predsync_core::Slot> {
    use predsync_core::Slot;
    Ok(match scalar {
        ScalarType::Bool => Slot::from_bool(value.extract::<bool>()?),
        ScalarType::U8 => Slot::from_u8(value.extract::<u8>()?),
        ScalarType::U16 => Slot::from_u16(value.extract::<u16>()?),
        ScalarType::U32 => Slot::from_u32(value.extract::<u32>()?),
        ScalarType::U64 => Slot::from_u64(value.extract::<u64>()?),
        ScalarType::I8 => Slot::from_i8(value.extract::<i8>()?),
        ScalarType::I16 => Slot::from_i16(value.extract::<i16>()?),
        ScalarType::I32 => Slot::from_i32(value.extract::<i32>()?),
        ScalarType::I64 => Slot::from_i64(value.extract::<i64>()?),
        ScalarType::F32 => Slot::from_f32(value.extract::<f32>()?),
        ScalarType::F64 => Slot::from_f64(value.extract::<f64>()?),
        ScalarType::Enum(name) => {
            if let Ok(idx) = value.extract::<u64>() {
                return Ok(Slot::from_u64(idx));
            }
            let s: String = if let Ok(s) = value.extract::<String>() {
                s
            } else {
                value.getattr("name")?.extract()?
            };
            let def = info
                .enums
                .get(name)
                .ok_or_else(|| PyValueError::new_err(format!("unknown enum {name}")))?;
            let idx = def
                .variants
                .iter()
                .position(|v| v == &s)
                .ok_or_else(|| PyValueError::new_err(format!("unknown variant {s}")))?;
            Slot::from_u64(idx as u64)
        }
    })
}

#[pyfunction]
fn message_ids(yaml: &str) -> PyResult<BTreeMap<String, u8>> {
    let set = parse_schema(yaml)
        .map_err(|e| PyValueError::new_err(e.to_string()))?
        .set;
    Ok(set
        .messages
        .iter()
        .map(|m| (m.qualified_name(), m.id))
        .collect())
}

#[pyfunction]
fn install_generated(py: Python<'_>, package_name: &str) -> PyResult<()> {
    let yaml = include_str!("../../../examples/generated_example/schema/telemetry.yaml");
    let set = parse_schema(yaml)
        .map_err(|e| PyRuntimeError::new_err(e.to_string()))?
        .set;
    let source = generate_python(&set, yaml).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let code = CString::new(source).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let file = CString::new("predsync/generated.py").unwrap();
    let name = CString::new("predsync.generated").unwrap();
    let module = PyModule::from_code(py, &code, &file, &name)?;
    let sys = py.import("sys")?;
    let modules = sys.getattr("modules")?.cast_into::<PyDict>()?;
    modules.set_item("predsync.generated", &module)?;
    let pkg = py.import(package_name)?;
    pkg.setattr("generated", &module)?;
    Ok(())
}

#[pyfunction]
#[pyo3(signature = (schema_yaml, *, message=0, tick_ns=1_000_000, max_resets_per_frame=None, registry=None))]
fn encoder_with_registry(
    schema_yaml: String,
    message: usize,
    tick_ns: u64,
    max_resets_per_frame: Option<u8>,
    registry: Option<&PyRegistry>,
) -> PyResult<PyEncoder> {
    let set = parse_schema(&schema_yaml)
        .map_err(|e| PyValueError::new_err(e.to_string()))?
        .set;
    let info = MessageInfo::from_set(&set, message)?;
    let encoder = if let Some(reg) = registry {
        Encoder::with_registry(
            &set,
            message,
            EncoderConfig {
                tick_ns,
                max_resets_per_frame,
            },
            &reg.inner,
        )
        .map_err(|e| PyValueError::new_err(format!("{e:?}")))?
    } else {
        Encoder::new(
            &set,
            message,
            EncoderConfig {
                tick_ns,
                max_resets_per_frame,
            },
        )
        .map_err(|e| PyValueError::new_err(format!("{e:?}")))?
    };
    Ok(PyEncoder {
        schema_yaml,
        info,
        encoder,
        _registry: None,
    })
}

#[pyfunction]
#[pyo3(signature = (schema_yaml, *, message=0, resync_n=3, registry=None))]
fn decoder_with_registry(
    schema_yaml: String,
    message: usize,
    resync_n: u8,
    registry: Option<&PyRegistry>,
) -> PyResult<PyDecoder> {
    let set = parse_schema(&schema_yaml)
        .map_err(|e| PyValueError::new_err(e.to_string()))?
        .set;
    let info = MessageInfo::from_set(&set, message)?;
    let decoder = if let Some(reg) = registry {
        Decoder::with_registry(&set, DecoderConfig { resync_n }, &reg.inner)
            .map_err(|e| PyValueError::new_err(format!("{e:?}")))?
    } else {
        Decoder::new(&set, DecoderConfig { resync_n })
            .map_err(|e| PyValueError::new_err(format!("{e:?}")))?
    };
    Ok(PyDecoder {
        info,
        decoder,
        _registry: None,
    })
}

#[pymodule]
fn predsync(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyEncoder>()?;
    m.add_class::<PyDecoder>()?;
    m.add_class::<PyDecodedFrame>()?;
    m.add_class::<PyRegistry>()?;
    m.add("EncodeError", m.py().get_type::<EncodeError>())?;
    m.add("DecodeError", m.py().get_type::<DecodeError>())?;
    m.add_function(wrap_pyfunction!(message_ids, m)?)?;
    m.add_function(wrap_pyfunction!(install_generated, m)?)?;
    m.add_function(wrap_pyfunction!(encoder_with_registry, m)?)?;
    m.add_function(wrap_pyfunction!(decoder_with_registry, m)?)?;
    Ok(())
}
