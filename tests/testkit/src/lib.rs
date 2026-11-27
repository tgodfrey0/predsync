//! Shared helpers for the golden-vector, differential and guarantee tests.

pub mod channel;
pub mod signals;

use predsync_compiler::parse_schema;
use predsync_core::predictor::{
    CubicPredictor, EwmaPredictor, HoldLastPredictor, LinearPredictor, QuadraticPredictor,
};
use predsync_core::storage::try_required_storage;
use predsync_core::{
    DecodeError, Decoded, Decoder, DecoderConfig, Encoder, EncoderConfig, FieldOut, Presence, Slot,
    Validity, Value, ValueRef,
    decoder::{
        DecodedBuf, DecodedBufStorage, DecodedField, DecodedValue, DecoderMessageStorage,
        DecoderStorage, FieldState, ParsedBuf, StagedFinal,
    },
    encoder::{EncoderStorage, FieldInfo, FinalValue, PlanBuf},
    managed::ManagedSlice,
};
use predsync_schema::{FieldType, MessageSchema, ScalarType as SchemaScalar};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

/// How much of the deterministic differential suite to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceMode {
    /// Five reviewed seeds plus 200 generated seeds; used on every commit.
    Quick,
    /// The full 10,000-seed suite; used nightly and before releases.
    Full,
}

/// The committed description of the full generated-trace suite.
#[derive(Debug, Clone)]
pub struct TraceManifest {
    pub generator: String,
    pub version: u64,
    pub seed_start: u64,
    pub seed_end: u64,
    pub frame_count: u64,
    pub hash: String,
}

/// Minimal JSON value used by the committed golden vectors.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    /// Look up a required object key.
    pub fn get(&self, key: &str) -> Result<&Json, String> {
        match self {
            Json::Obj(map) => map
                .get(key)
                .ok_or_else(|| format!("missing JSON key {key}")),
            _ => Err("expected JSON object".into()),
        }
    }

    /// Look up an optional object key.
    pub fn optional(&self, key: &str) -> Result<Option<&Json>, String> {
        match self {
            Json::Obj(map) => Ok(map.get(key)),
            _ => Err("expected JSON object".into()),
        }
    }

    /// Borrow a JSON string.
    pub fn as_str(&self) -> Result<&str, String> {
        match self {
            Json::Str(text) => Ok(text),
            _ => Err("expected JSON string".into()),
        }
    }

    /// Borrow a JSON boolean.
    pub fn as_bool(&self) -> Result<bool, String> {
        match self {
            Json::Bool(value) => Ok(*value),
            _ => Err("expected JSON bool".into()),
        }
    }

    /// Borrow a JSON number as an unsigned integer.
    pub fn as_u64(&self) -> Result<u64, String> {
        match self {
            Json::Num(value) => Ok(*value as u64),
            _ => Err("expected JSON number".into()),
        }
    }

    /// Borrow a JSON number.
    pub fn as_f64(&self) -> Result<f64, String> {
        match self {
            Json::Num(value) => Ok(*value),
            _ => Err("expected JSON number".into()),
        }
    }

    /// Borrow a JSON array.
    pub fn as_array(&self) -> Result<&[Json], String> {
        match self {
            Json::Arr(items) => Ok(items),
            _ => Err("expected JSON array".into()),
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn parse(mut self) -> Result<Json, String> {
        let value = self.value()?;
        self.whitespace();
        if self.pos != self.bytes.len() {
            return Err(format!("trailing JSON data at byte {}", self.pos));
        }
        Ok(value)
    }

    fn whitespace(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn byte(&self) -> Result<u8, String> {
        self.bytes
            .get(self.pos)
            .copied()
            .ok_or_else(|| format!("unexpected end of JSON at byte {}", self.pos))
    }

    fn value(&mut self) -> Result<Json, String> {
        self.whitespace();
        match self.byte()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => {
                self.literal(b"true")?;
                Ok(Json::Bool(true))
            }
            b'f' => {
                self.literal(b"false")?;
                Ok(Json::Bool(false))
            }
            b'n' => {
                self.literal(b"null")?;
                Ok(Json::Null)
            }
            b'-' | b'0'..=b'9' => self.number(),
            other => Err(format!("unexpected JSON byte {other} at {}", self.pos)),
        }
    }

    fn literal(&mut self, text: &[u8]) -> Result<(), String> {
        let end = self.pos + text.len();
        if end > self.bytes.len() || &self.bytes[self.pos..end] != text {
            return Err(format!("invalid JSON literal at byte {}", self.pos));
        }
        self.pos = end;
        Ok(())
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'
            )
        {
            self.pos += 1;
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
        text.parse()
            .map(Json::Num)
            .map_err(|_| format!("invalid JSON number at byte {start}"))
    }

    fn string(&mut self) -> Result<String, String> {
        if self.byte()? != b'"' {
            return Err(format!("expected string at byte {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let byte = self.byte()?;
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escaped = self.byte()?;
                    self.pos += 1;
                    match escaped {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.hex4()?;
                            let character = char::from_u32(code)
                                .ok_or_else(|| format!("invalid JSON escape \\u{code:04x}"))?;
                            out.push(character);
                        }
                        other => return Err(format!("unsupported JSON escape \\{other}")),
                    }
                }
                _ => out.push(byte as char),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..4 {
            let byte = self.byte()?;
            self.pos += 1;
            let digit = (byte as char).to_digit(16).ok_or_else(|| {
                format!("invalid hex digit in JSON escape at byte {}", self.pos - 1)
            })?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn object(&mut self) -> Result<Json, String> {
        if self.byte()? != b'{' {
            return Err(format!("expected object at byte {}", self.pos));
        }
        self.pos += 1;
        let mut map = BTreeMap::new();
        loop {
            self.whitespace();
            if self.byte()? == b'}' {
                self.pos += 1;
                return Ok(Json::Obj(map));
            }
            let key = self.string()?;
            self.whitespace();
            if self.byte()? != b':' {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            self.pos += 1;
            let value = self.value()?;
            map.insert(key, value);
            self.whitespace();
            if self.byte()? == b',' {
                self.pos += 1;
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        if self.byte()? != b'[' {
            return Err(format!("expected array at byte {}", self.pos));
        }
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.whitespace();
            if self.byte()? == b']' {
                self.pos += 1;
                return Ok(Json::Arr(items));
            }
            items.push(self.value()?);
            self.whitespace();
            if self.byte()? == b',' {
                self.pos += 1;
            }
        }
    }
}

/// Parse one JSON document.
pub fn json(text: &str) -> Result<Json, String> {
    JsonParser::new(text).parse()
}

/// Repository root inferred from this crate's manifest location.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Directory containing all golden vectors and the trace manifest.
pub fn vectors_dir() -> PathBuf {
    repo_root().join("tests/vectors")
}

/// Directory containing the Python reference model and trace generator.
pub fn reference_dir() -> PathBuf {
    repo_root().join("tests/reference")
}

/// Every committed JSON file under `tests/vectors`.
pub fn all_vector_paths() -> Vec<PathBuf> {
    let mut paths = fs::read_dir(vectors_dir())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            path.extension()
                .is_some_and(|extension| extension == "json")
                && name != "message_ids.json"
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

/// All scenario vectors (predictor traces and manifests are excluded).
pub fn scenario_paths() -> Vec<PathBuf> {
    let mut paths = fs::read_dir(vectors_dir())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            if path.extension().is_none_or(|extension| extension != "json") {
                return false;
            }
            let Ok(text) = fs::read_to_string(path) else {
                return false;
            };
            let Ok(vector) = json(&text) else {
                return false;
            };
            vector.get("schema_yaml").is_ok() && vector.get("steps").is_ok()
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

/// The five hand-reviewed `diff_seed_*.json` vectors that gate every PR.
pub fn reviewed_paths() -> Vec<PathBuf> {
    let mut paths = fs::read_dir(vectors_dir())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            path.extension()
                .is_some_and(|extension| extension == "json")
                && name.starts_with("diff_seed_")
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

/// Version of `gen_traces.py` that this testkit knows how to verify.
const MANIFEST_VERSION: u64 = 1;

/// Read the committed description of the full generated-trace suite.
pub fn manifest() -> Result<TraceManifest, String> {
    let path = vectors_dir().join("traces.manifest.json");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value = json(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let generator = value.get("generator")?.as_str()?.to_owned();
    if generator != "tests/reference/gen_traces.py" {
        return Err(format!(
            "{}: unexpected generator {generator}",
            path.display()
        ));
    }
    let version = value.get("version")?.as_u64()?;
    if version != MANIFEST_VERSION {
        return Err(format!(
            "{}: generator version {version}, expected {MANIFEST_VERSION}",
            path.display()
        ));
    }
    let seed_start = value.get("seed_start")?.as_u64()?;
    let seed_end = value.get("seed_end")?.as_u64()?;
    if seed_start > seed_end {
        return Err(format!("{}: invalid seed range", path.display()));
    }
    let frame_count = value.get("frame_count")?.as_u64()?;
    if frame_count == 0 {
        return Err(format!("{}: frame_count must be positive", path.display()));
    }
    let hash = value.get("hash")?.as_str()?.to_owned();
    if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("{}: hash is not a SHA-256 digest", path.display()));
    }
    Ok(TraceManifest {
        generator,
        version,
        seed_start,
        seed_end,
        frame_count,
        hash,
    })
}

/// Tier selected by `PREDSYNC_TRACES` (`full`, `nightly` or `release`).
pub fn trace_mode() -> TraceMode {
    match env::var("PREDSYNC_TRACES").as_deref() {
        Ok("full") | Ok("nightly") | Ok("release") => TraceMode::Full,
        _ => TraceMode::Quick,
    }
}

fn generator_command() -> Command {
    let python = env::var("PY").unwrap_or_else(|_| "python3".into());
    let mut command = Command::new(python);
    command.arg(reference_dir().join("gen_traces.py"));
    command
}

/// Stream an inclusive seed range from the deterministic generator.
pub fn generate_traces(start: u64, end: u64) -> Result<Vec<u8>, String> {
    let output = generator_command()
        .arg("--seeds")
        .arg(format!("{start}..{end}"))
        .output()
        .map_err(|error| format!("cannot run trace generator: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "trace generator failed for {start}..{end}: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output.stdout)
}

/// Stream one seed, for reproducible debugging with `gen_traces.py --seed N`.
pub fn generate_single_trace(seed: u64) -> Result<Vec<u8>, String> {
    let output = generator_command()
        .arg("--seed")
        .arg(seed.to_string())
        .output()
        .map_err(|error| format!("cannot run trace generator: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "trace generator failed for seed {seed}: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output.stdout)
}

/// SHA-256 of the concatenated trace bytes, as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bit_length = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());

    let (chunks, _) = message.as_chunks::<64>();
    for chunk in chunks {
        let mut words = [0u32; 64];
        for (index, word) in words.iter_mut().enumerate().take(16) {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
        let (mut e, mut f, mut g, mut hh) = (state[4], state[5], state[6], state[7]);
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(hh);
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Run one committed vector file through the Rust encoder and decoder.
pub fn run_vector(path: &Path) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let vector = json(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    run_object(&vector, &path.display().to_string(), false)
}

/// Run one committed vector through the borrowed-storage (`with_storage`) engine.
pub fn run_vector_no_alloc(path: &Path) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let vector = json(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    run_object(&vector, &path.display().to_string(), true)
}

/// Run one committed predictor trace through the Rust predictor implementations.
pub fn run_predictor_trace(path: &Path) -> Result<(), String> {
    let label = path.display().to_string();
    let text = fs::read_to_string(path).map_err(|error| format!("{label}: {error}"))?;
    let trace = json(&text).map_err(|error| format!("{label}: {error}"))?;
    let kind = trace.get("kind")?.as_str()?;
    let window = match trace.get("window") {
        Ok(value) => value.as_u64()? as usize,
        Err(_) => 1,
    };
    let samples = predictor_samples(&trace, &label)?;
    let queries = predictor_queries(&trace, &label)?;

    match kind {
        "ewma" => {
            let alpha = trace.get("alpha")?.as_f64()?;
            if !alpha.is_finite() || alpha <= 0.0 || alpha > 1.0 {
                return Err(format!("{label}: invalid alpha {alpha}"));
            }
            let mut predictor = EwmaPredictor::new(alpha);
            for &(t, x) in &samples {
                predictor
                    .update(t, x)
                    .map_err(|error| format!("{label}: {error:?}"))?;
            }
            for &(t, expected) in &queries {
                check_prediction(&label, t, expected, predictor.predict(t))?;
            }
        }
        "linear" => {
            let mut predictor = LinearPredictor::new(window);
            for &(t, x) in &samples {
                predictor
                    .update(t, x)
                    .map_err(|error| format!("{label}: {error:?}"))?;
            }
            for &(t, expected) in &queries {
                check_prediction(&label, t, expected, predictor.predict(t))?;
            }
        }
        "quadratic" => {
            let mut predictor = QuadraticPredictor::new(window);
            for &(t, x) in &samples {
                predictor
                    .update(t, x)
                    .map_err(|error| format!("{label}: {error:?}"))?;
            }
            for &(t, expected) in &queries {
                check_prediction(&label, t, expected, predictor.predict(t))?;
            }
        }
        "cubic" => {
            let mut predictor = CubicPredictor::new(window);
            for &(t, x) in &samples {
                predictor
                    .update(t, x)
                    .map_err(|error| format!("{label}: {error:?}"))?;
            }
            for &(t, expected) in &queries {
                check_prediction(&label, t, expected, predictor.predict(t))?;
            }
        }
        "hold_last" => {
            let mut predictor = HoldLastPredictor::new(window);
            for &(t, x) in &samples {
                predictor
                    .update(t, x)
                    .map_err(|error| format!("{label}: {error:?}"))?;
            }
            for &(t, expected) in &queries {
                check_prediction(&label, t, expected, predictor.predict(t))?;
            }
        }
        other => return Err(format!("{label}: unknown predictor kind {other}")),
    }
    Ok(())
}

fn predictor_samples(trace: &Json, label: &str) -> Result<Vec<(u64, f64)>, String> {
    trace
        .get("samples")?
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            let pair = sample.as_array()?;
            if pair.len() != 2 {
                return Err(format!("{label}: sample {index} is not a [t, x] pair"));
            }
            Ok((pair[0].as_u64()?, pair[1].as_f64()?))
        })
        .collect()
}

fn predictor_queries(trace: &Json, label: &str) -> Result<Vec<(u64, f64)>, String> {
    trace
        .get("queries")?
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, query)| {
            let t = query.get("t")?.as_u64()?;
            let expected = query.get("expect")?.as_f64()?;
            if expected.is_nan() {
                return Err(format!("{label}: query {index} has a NaN expectation"));
            }
            Ok((t, expected))
        })
        .collect()
}

fn check_prediction(label: &str, t: u64, expected: f64, got: Option<f64>) -> Result<(), String> {
    if got != Some(expected) {
        return Err(format!(
            "{label}: t={t} prediction expected {expected}, got {got:?}"
        ));
    }
    Ok(())
}

/// Run one generated trace line through the Rust encoder and decoder.
pub fn run_trace_line(line: &str) -> Result<(), String> {
    run_trace_line_with(line, false)
}

/// Run one generated trace line through the borrowed-storage engine.
pub fn run_trace_line_no_alloc(line: &str) -> Result<(), String> {
    run_trace_line_with(line, true)
}

fn run_trace_line_with(line: &str, bounded: bool) -> Result<(), String> {
    let vector = json(line).map_err(|error| format!("generated trace: {error}"))?;
    let label = match (vector.get("seed"), vector.get("scenario")) {
        (Ok(seed), Ok(scenario)) => format!(
            "seed {} ({})",
            seed.as_u64().unwrap_or(u64::MAX),
            scenario.as_str().unwrap_or("unknown")
        ),
        _ => "generated trace".into(),
    };
    run_object(&vector, &label, bounded)
}

fn make_encoder(
    set: &predsync_schema::SchemaSet,
    message_index: usize,
    cfg: EncoderConfig,
    bounded: bool,
) -> Result<Encoder<'static>, String> {
    if !bounded {
        return Encoder::new(set, message_index, cfg).map_err(|error| format!("{error:?}"));
    }
    let schema = set.as_schema_ref();
    let layout = try_required_storage(&schema, message_index)
        .map_err(|error| format!("storage layout: {error:?}"))?;
    let storage = EncoderStorage {
        fields: ManagedSlice::owned(vec![FieldInfo::default(); layout.field_count]),
        pred_indices: ManagedSlice::owned(vec![0usize; layout.field_count]),
        field_to_pred: ManagedSlice::owned(vec![None; layout.field_count]),
        predictors: ManagedSlice::owned((0..layout.predictor_count).map(|_| None).collect()),
        predictor_fields: ManagedSlice::owned(vec![0usize; layout.predictor_count]),
        since_refresh: ManagedSlice::owned(vec![0u64; layout.predictor_count]),
        since_reset: ManagedSlice::owned(vec![0u64; layout.predictor_count]),
        opaque_words: ManagedSlice::owned(vec![0u64; layout.opaque_words_per_state]),
        opaque_bytes: ManagedSlice::owned(vec![0u8; layout.opaque_bytes_per_state]),
    };
    Encoder::with_storage(&schema, message_index, cfg, None, storage)
        .map_err(|error| format!("{error:?}"))
}

fn make_decoder(
    set: &predsync_schema::SchemaSet,
    cfg: DecoderConfig,
    bounded: bool,
) -> Result<Decoder<'static>, String> {
    if !bounded {
        return Decoder::new(set, cfg).map_err(|error| format!("{error:?}"));
    }
    let schema = set.as_schema_ref();
    let mut messages = Vec::new();
    for (message_index, message) in schema.messages.as_slice().iter().enumerate() {
        let layout = try_required_storage(&schema, message_index)
            .map_err(|error| format!("storage layout: {error:?}"))?;
        messages.push(DecoderMessageStorage {
            fields: ManagedSlice::owned(vec![FieldInfo::default(); layout.field_count]),
            pred_indices: ManagedSlice::owned(vec![0usize; layout.field_count]),
            field_to_pred: ManagedSlice::owned(vec![None; layout.field_count]),
            predictors: ManagedSlice::owned((0..layout.predictor_count).map(|_| None).collect()),
            states: ManagedSlice::owned(vec![FieldState::Unknown; layout.predictor_count]),
            opaque_words: ManagedSlice::owned(vec![0u64; layout.opaque_words_per_state]),
            opaque_bytes: ManagedSlice::owned(vec![0u8; layout.opaque_bytes_per_state]),
            staging_words: ManagedSlice::owned(vec![0u64; layout.staging_words]),
            staging_bytes: ManagedSlice::owned(vec![0u8; layout.staging_bytes]),
            expected_seq: 0,
            last_wire_ticks: None,
            last_t: None,
            stale_run: 0,
            last_stale_seq: 0,
            message_id: message.id,
        });
    }
    Decoder::with_storage(
        &schema,
        cfg,
        None,
        DecoderStorage {
            messages: ManagedSlice::owned(messages),
        },
    )
    .map_err(|error| format!("{error:?}"))
}

fn run_object(vector: &Json, label: &str, bounded: bool) -> Result<(), String> {
    let yaml = vector.get("schema_yaml")?.as_str()?;
    let set = parse_schema(yaml)
        .map_err(|error| format!("{label}: schema parse failed: {error:?}"))?
        .set;
    let encoder_config = vector.get("encoder")?;
    let encoder_cfg = EncoderConfig {
        tick_ns: encoder_config.get("tick_ns")?.as_u64()?,
        max_resets_per_frame: match encoder_config.get("max_resets_per_frame")? {
            Json::Null => None,
            value => Some(value.as_u64()? as u8),
        },
    };
    let decoder_cfg = DecoderConfig {
        resync_n: vector.get("decoder")?.get("resync_n")?.as_u64()? as u8,
    };
    let mut encoder = make_encoder(&set, 0, encoder_cfg, bounded)
        .map_err(|error| format!("{label}: encoder config: {error:?}"))?;
    let mut decoder = make_decoder(&set, decoder_cfg, bounded)
        .map_err(|error| format!("{label}: decoder config: {error:?}"))?;

    let steps = vector.get("steps")?.as_array()?;
    let mut frames: Vec<Option<Vec<u8>>> = vec![None; steps.len()];
    let mut last_decoded: Option<Decoded> = None;
    let mut last_error: Option<DecodeError> = None;

    for (index, step) in steps.iter().enumerate() {
        let op = step.get("op")?.as_str()?;
        match op {
            "encode" => {
                run_encode_step(label, index, step, &set, &mut encoder, &mut frames, bounded)?
            }
            "deliver" | "feed_hex" => run_feed_step(
                label,
                index,
                step,
                op,
                &set,
                &frames,
                &mut decoder,
                &mut last_decoded,
                &mut last_error,
                bounded,
            )?,
            "expect_decoded" => check_decoded(
                label,
                index,
                step,
                &set,
                last_decoded.as_ref(),
                last_error.as_ref(),
            )?,
            "drop" => {}
            other => return Err(format!("{label} step {index}: unknown op {other}")),
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_encode_step(
    label: &str,
    index: usize,
    step: &Json,
    set: &predsync_schema::SchemaSet,
    encoder: &mut Encoder,
    frames: &mut [Option<Vec<u8>>],
    bounded: bool,
) -> Result<(), String> {
    let message = &set.messages[0];
    let values = values_for(message, step.get("values")?.as_array()?)?;
    let now_ns = step.get("now_ns")?.as_u64()?;
    let capacity = step.optional("out_cap")?.map_or(Ok(4096usize), |value| {
        value.as_u64().map(|number| number as usize)
    })?;
    let mut out = vec![0u8; capacity];
    let expect = step.get("expect")?;

    let layout = try_required_storage(&set.as_schema_ref(), 0)
        .map_err(|error| format!("storage layout: {error:?}"))?;
    let refs: Vec<ValueRef<'_>> = values.iter().map(Value::as_ref).collect();
    let mut presence = vec![Presence::Predicted; layout.predictor_count];
    let mut finals: Vec<Option<FinalValue<'_>>> = vec![None; layout.field_count];
    let mut plan = PlanBuf {
        presence: &mut presence,
        finals: &mut finals,
        len: 0,
        t: 0,
        generation: 0,
    };
    let encode_result = if bounded {
        encoder
            .plan_into(&refs, now_ns, &mut plan)
            .and_then(|_| encoder.commit_into(&plan, &mut out))
    } else {
        encoder.encode(&values, now_ns, &mut out)
    };

    if let Some(expected) = expect.optional("error")? {
        let error = encode_result.expect_err("expected an encode error");
        let actual = format!("{error:?}");
        let wanted = expected.as_str()?;
        if actual != wanted {
            return Err(format!(
                "{label} step {index}: encode error expected {wanted}, got {actual}"
            ));
        }
        frames[index] = None;
        return Ok(());
    }

    let info = encode_result
        .map_err(|error| format!("{label} step {index}: unexpected encode error {error:?}"))?;
    let frame = out[..info.len].to_vec();
    frames[index] = Some(frame.clone());

    let expected_hex = expect.get("frame_hex")?.as_str()?;
    let actual_hex: String = frame.iter().map(|byte| format!("{byte:02x}")).collect();
    if actual_hex != expected_hex {
        let wanted = hex_bytes(expected_hex)?;
        let position = first_byte_diff(&frame, &wanted).ok_or_else(|| {
            format!("{label} step {index}: frame mismatch with no differing byte")
        })?;
        let got = frame.get(position).map_or(0, |byte| *byte);
        let expected = wanted.get(position).map_or(0, |byte| *byte);
        return Err(format!(
            "{label} step {index}: frame byte {position}: expected {expected:02x}, got {got:02x}; frame {actual_hex}"
        ));
    }

    for key in ["n_predicted", "n_included", "n_refresh", "n_reset"] {
        if let Some(expected) = expect.optional(key)? {
            let actual = match key {
                "n_predicted" => info.n_predicted,
                "n_included" => info.n_included,
                "n_refresh" => info.n_refresh,
                _ => info.n_reset,
            };
            if u64::from(actual) != expected.as_u64()? {
                return Err(format!(
                    "{label} step {index}: {key} expected {}, got {actual}",
                    expected.as_u64()?
                ));
            }
        }
    }

    if let Some(expected) = expect.optional("bound_applies")? {
        let expected = expected.as_array()?;
        if expected.len() > 64 {
            return Err(format!(
                "{label} step {index}: bound_applies length {} exceeds 64",
                expected.len()
            ));
        }
        for (field_index, value) in expected.iter().enumerate() {
            if info.bound_applies(field_index) != value.as_bool()? {
                return Err(format!(
                    "{label} step {index}: bound_applies[{field_index}] expected {}, got {}",
                    value.as_bool()?,
                    info.bound_applies(field_index)
                ));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_feed_step(
    label: &str,
    index: usize,
    step: &Json,
    op: &str,
    set: &predsync_schema::SchemaSet,
    frames: &[Option<Vec<u8>>],
    decoder: &mut Decoder,
    last_decoded: &mut Option<Decoded>,
    last_error: &mut Option<DecodeError>,
    bounded: bool,
) -> Result<(), String> {
    let frame = if op == "deliver" {
        let from = step.get("from_step")?.as_u64()? as usize;
        frames
            .get(from)
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("{label} step {index}: no encoded frame at step {from}"))?
            .clone()
    } else {
        hex_bytes(step.get("hex")?.as_str()?)?
    };

    *last_decoded = None;
    *last_error = None;
    if bounded {
        let layout = try_required_storage(&set.as_schema_ref(), 0)
            .map_err(|error| format!("storage layout: {error:?}"))?;
        let field_count = layout.field_count;
        let pred_count = layout.predictor_count;
        let mut presence = vec![Presence::Predicted; pred_count];
        let mut finals: Vec<Option<StagedFinal>> = vec![None; field_count];
        let mut outputs = vec![
            DecodedField {
                validity: Validity::Unknown,
                value: DecodedValue::Scalar(Slot(0)),
            };
            field_count
        ];
        let mut parsed = ParsedBuf {
            message_index: 0,
            seq: 0,
            wire_ticks: 0,
            presence: &mut presence,
            finals: &mut finals,
        };
        let mut out = DecodedBufStorage {
            fields: &mut outputs,
        };
        match decoder.decode_into(&frame, &mut parsed, &mut out) {
            Ok(decoded) => *last_decoded = Some(owned_decoded(decoded)),
            Err(error) => *last_error = Some(error),
        }
    } else {
        match decoder.feed(&frame) {
            Ok(decoded) => *last_decoded = Some(decoded),
            Err(error) => *last_error = Some(error),
        }
    }

    if let Some(expect) = step.optional("expect")? {
        if let Some(expected) = expect.optional("error")? {
            let error = last_error
                .as_ref()
                .ok_or_else(|| format!("{label} step {index}: expected a decode error"))?;
            let actual = decode_error_name(error);
            let wanted = expected.as_str()?;
            if actual != wanted {
                return Err(format!(
                    "{label} step {index}: decode error expected {wanted}, got {actual}"
                ));
            }
        } else if let Some(error) = last_error {
            return Err(format!(
                "{label} step {index}: unexpected decode error {error:?}"
            ));
        }
    }
    Ok(())
}

fn owned_decoded(decoded: DecodedBuf<'_>) -> Decoded {
    Decoded {
        message_index: decoded.message_index,
        fields: decoded
            .fields
            .iter()
            .map(|field| FieldOut {
                validity: field.validity,
                value: match field.value {
                    DecodedValue::Scalar(slot) => Value::Scalar(slot),
                    DecodedValue::Str(bytes) => {
                        Value::Str(String::from_utf8_lossy(bytes).into_owned())
                    }
                    DecodedValue::ListWords(words) => {
                        Value::List(words.iter().copied().map(Slot).collect())
                    }
                },
            })
            .collect(),
        missed: decoded.missed,
        resynced: decoded.resynced,
    }
}

fn check_decoded(
    label: &str,
    index: usize,
    step: &Json,
    set: &predsync_schema::SchemaSet,
    decoded: Option<&Decoded>,
    error: Option<&DecodeError>,
) -> Result<(), String> {
    let decoded = decoded
        .ok_or_else(|| format!("{label} step {index}: no decoded frame after error {error:?}"))?;
    let message = &set.messages[decoded.message_index];
    let expected_fields = step.get("fields")?.as_array()?;
    if expected_fields.len() != decoded.fields.len() {
        return Err(format!(
            "{label} step {index}: field count expected {}, got {}",
            expected_fields.len(),
            decoded.fields.len()
        ));
    }
    for (field_index, expected) in expected_fields.iter().enumerate() {
        let validity = parse_validity(expected.get("validity")?.as_str()?)?;
        if decoded.fields[field_index].validity != validity {
            return Err(format!(
                "{label} step {index}: field {field_index} validity expected {validity:?}, got {:?}",
                decoded.fields[field_index].validity
            ));
        }
        let expected_value = expected.get("value")?;
        let wanted = if matches!(expected_value, Json::Null) {
            Value::Scalar(Slot(0))
        } else {
            value_for(message, field_index, expected_value)?
        };
        if decoded.fields[field_index].value != wanted {
            return Err(format!(
                "{label} step {index}: field {field_index} value expected {wanted:?}, got {:?}",
                decoded.fields[field_index].value
            ));
        }
    }
    if let Some(expected) = step.optional("missed")?
        && u64::from(decoded.missed) != expected.as_u64()?
    {
        return Err(format!(
            "{label} step {index}: missed expected {}, got {}",
            expected.as_u64()?,
            decoded.missed
        ));
    }
    if let Some(expected) = step.optional("resynced")?
        && decoded.resynced != expected.as_bool()?
    {
        return Err(format!(
            "{label} step {index}: resynced expected {}, got {}",
            expected.as_bool()?,
            decoded.resynced
        ));
    }
    Ok(())
}

fn parse_validity(text: &str) -> Result<Validity, String> {
    match text {
        "Valid" => Ok(Validity::Valid),
        "Predicted" => Ok(Validity::Predicted),
        "Unknown" => Ok(Validity::Unknown),
        "ReSync" => Ok(Validity::ReSync),
        other => Err(format!("unknown validity {other}")),
    }
}

fn decode_error_name(error: &DecodeError) -> &'static str {
    match error {
        DecodeError::TooShort => "TooShort",
        DecodeError::CrcMismatch => "CrcMismatch",
        DecodeError::UnknownMessage => "UnknownMessage",
        DecodeError::Malformed => "Malformed",
        DecodeError::StaleFrame => "StaleFrame",
    }
}

fn values_for(message: &MessageSchema, inputs: &[Json]) -> Result<Vec<Value>, String> {
    inputs
        .iter()
        .enumerate()
        .map(|(index, input)| value_for(message, index, input))
        .collect()
}

fn value_for(message: &MessageSchema, index: usize, input: &Json) -> Result<Value, String> {
    match &message.fields[index].ty {
        FieldType::Scalar(ty) => Ok(Value::Scalar(scalar(ty, message, input)?)),
        FieldType::String => Ok(Value::Str(input.as_str()?.to_owned())),
        FieldType::List(ty) => Ok(Value::List(
            input
                .as_array()?
                .iter()
                .map(|item| scalar(ty, message, item))
                .collect::<Result<Vec<_>, _>>()?,
        )),
    }
}

fn scalar(ty: &SchemaScalar, message: &MessageSchema, input: &Json) -> Result<Slot, String> {
    Ok(match ty {
        SchemaScalar::Bool => Slot::from_bool(match input {
            Json::Bool(flag) => *flag,
            Json::Num(number) => *number != 0.0,
            _ => return Err("invalid bool value".into()),
        }),
        SchemaScalar::Enum(name) => {
            let variants = &message
                .enums
                .iter()
                .find(|definition| definition.name == *name)
                .ok_or_else(|| format!("unknown enum {name}"))?
                .variants;
            let index = match input {
                Json::Str(text) => variants
                    .iter()
                    .position(|variant| variant == text)
                    .ok_or_else(|| format!("unknown enum variant {text}"))?
                    as u64,
                Json::Num(number) => *number as u64,
                _ => return Err("invalid enum value".into()),
            };
            Slot::from_u64(index)
        }
        SchemaScalar::U8 => Slot::from_u8(input.as_f64()? as u8),
        SchemaScalar::U16 => Slot::from_u16(input.as_f64()? as u16),
        SchemaScalar::U32 => Slot::from_u32(input.as_f64()? as u32),
        SchemaScalar::U64 => Slot::from_u64(input.as_u64()?),
        SchemaScalar::I8 => Slot::from_i8(input.as_f64()? as i8),
        SchemaScalar::I16 => Slot::from_i16(input.as_f64()? as i16),
        SchemaScalar::I32 => Slot::from_i32(input.as_f64()? as i32),
        SchemaScalar::I64 => Slot::from_i64(input.as_f64()? as i64),
        SchemaScalar::F32 => Slot::from_f32(input.as_f64()? as f32),
        SchemaScalar::F64 => Slot::from_f64(input.as_f64()?),
    })
}

fn hex_bytes(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err(format!("odd-length hex string {text}"));
    }
    (0..text.len())
        .step_by(2)
        .map(|position| {
            u8::from_str_radix(&text[position..position + 2], 16)
                .map_err(|_| format!("invalid hex byte at {position} in {text}"))
        })
        .collect()
}

fn first_byte_diff(actual: &[u8], expected: &[u8]) -> Option<usize> {
    let common = actual.len().min(expected.len());
    (0..common)
        .find(|&index| actual[index] != expected[index])
        .or((actual.len() != expected.len()).then_some(common))
}
