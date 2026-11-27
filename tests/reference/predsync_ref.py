"""Python reference model for predsync (M1).

Implemented from Implementation Plan.md sections 2.2-2.8 and 2.11 plus
Pseudocode Spec.md sections 3-5, with the guide's amendments applied.
"""

import json
import math
import re
import struct
from dataclasses import dataclass, field as dc_field
from enum import IntEnum

TICK_BITS = 16
SEQ_BITS = 8
SEQ_HALF = 128
RESYNC_N = 3
MAX_LEN = 65535


class Presence(IntEnum):
    PREDICTED = 0
    INCLUDED = 1
    REFRESH = 2
    RESET = 3


class Validity(IntEnum):
    VALID = 1
    PREDICTED = 2
    UNKNOWN = 3
    RESYNC = 4


class FieldState(IntEnum):
    TRUSTED = 1
    UNKNOWN = 2
    RESYNC = 3


VALIDITY_NAMES = {
    Validity.VALID: "Valid",
    Validity.PREDICTED: "Predicted",
    Validity.UNKNOWN: "Unknown",
    Validity.RESYNC: "ReSync",
}


class EncodeError(Exception):
    def __init__(self, kind, index=None):
        super().__init__(kind if index is None else f"{kind}({index})")
        self.kind = kind
        self.index = index


class DecodeError(Exception):
    def __init__(self, kind):
        super().__init__(kind)
        self.kind = kind


@dataclass
class FinalValue:
    value: object
    q: object = None
    saturated: bool = False
    items: list = dc_field(default_factory=list)


@dataclass
class Plan:
    presence: list
    finals: list
    t: int
    length: int
    generation: int


@dataclass
class EncodeInfo:
    length: int
    n_predicted: int
    n_included: int
    n_refresh: int
    n_reset: int
    bound_applies: list


@dataclass
class Decoded:
    message_index: int
    fields: list
    missed: int
    resynced: bool


@dataclass
class Parsed:
    message_index: int
    seq: int
    wire_ticks: int
    presence: list
    finals: list


# --- Bits, CRC and hashes -------------------------------------------------


def write_bits(buf, bit_pos, width, value):
    """Write the low ``width`` bits of ``value`` LSB-first into ``buf``."""
    if not 0 <= width <= 64:
        raise ValueError("width out of range")
    if bit_pos < 0 or bit_pos + width > len(buf) * 8:
        raise IndexError("write past end of buffer")
    value &= (1 << width) - 1
    for i in range(width):
        if value & (1 << i):
            pos = bit_pos + i
            buf[pos // 8] |= 1 << (pos % 8)


def read_bits(buf, bit_pos, width):
    """Read ``width`` bits LSB-first from ``buf``."""
    if not 0 <= width <= 64:
        raise ValueError("width out of range")
    if bit_pos < 0 or bit_pos + width > len(buf) * 8:
        raise IndexError("read past end of buffer")
    value = 0
    for i in range(width):
        pos = bit_pos + i
        value |= ((buf[pos // 8] >> (pos % 8)) & 1) << i
    return value


_CRC_TABLE = []
for _i in range(256):
    _c = _i
    for _ in range(8):
        _c = (_c >> 1) ^ (0x8408 if _c & 1 else 0)
    _CRC_TABLE.append(_c & 0xFFFF)


def crc16(data):
    """CRC-16/IBM-SDLC (poly 0x1021 reflected, init/xorout 0xFFFF)."""
    crc = 0xFFFF
    for byte in data:
        crc = (crc >> 8) ^ _CRC_TABLE[(crc ^ byte) & 0xFF]
    return crc ^ 0xFFFF


def fnv1a32(data):
    """FNV-1a 32-bit over bytes."""
    h = 0x811C9DC5
    for byte in data:
        h = ((h ^ byte) * 0x01000193) & 0xFFFFFFFF
    return h


def fnv1a64(data):
    """FNV-1a 64-bit over bytes."""
    h = 0xCBF29CE484222325
    for byte in data:
        h = ((h ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def message_id(qualified_name):
    """Fold FNV-1a 32 of the qualified name into one byte."""
    h = fnv1a32(qualified_name.encode("utf-8"))
    return (h ^ (h >> 8) ^ (h >> 16) ^ (h >> 24)) & 0xFF


def f64_bits(x):
    return struct.unpack("<Q", struct.pack("<d", x))[0]


def window_state_hash(samples):
    data = bytearray(len(samples).to_bytes(8, "little"))
    for t, x in samples:
        data.extend(int(t).to_bytes(8, "little"))
        data.extend(f64_bits(x).to_bytes(8, "little"))
    return fnv1a64(bytes(data))


# --- Minimal YAML loader --------------------------------------------------


def _strip_comment(line):
    out = []
    quote = None
    for ch in line:
        if quote is not None:
            out.append(ch)
            if ch == quote:
                quote = None
        elif ch in "'\"":
            quote = ch
            out.append(ch)
        elif ch == "#":
            break
        else:
            out.append(ch)
    return "".join(out).rstrip()


def _split_top(text, sep):
    parts = []
    depth = 0
    quote = None
    start = 0
    for i, ch in enumerate(text):
        if quote is not None:
            if ch == quote:
                quote = None
        elif ch in "'\"":
            quote = ch
        elif ch in "[{":
            depth += 1
        elif ch in "]}":
            depth -= 1
        elif ch == sep and depth == 0:
            parts.append(text[start:i])
            start = i + 1
    parts.append(text[start:])
    return parts


def _parse_scalar(text):
    text = text.strip()
    if not text:
        return None
    if len(text) >= 2 and text[0] in "'\"" and text[-1] == text[0]:
        return text[1:-1]
    if text.startswith("[") and text.endswith("]"):
        return [_parse_scalar(part) for part in _split_top(text[1:-1], ",") if part.strip()]
    if text.startswith("{") and text.endswith("}"):
        result = {}
        for part in _split_top(text[1:-1], ","):
            if not part.strip():
                continue
            key, value = part.split(":", 1)
            result[key.strip()] = _parse_scalar(value)
        return result
    low = text.lower()
    if low == "true":
        return True
    if low == "false":
        return False
    if low in ("null", "~"):
        return None
    if re.fullmatch(r"[+-]?\d+", text):
        return int(text)
    try:
        return float(text)
    except ValueError:
        return text


def _parse_blocks(lines, index, indent):
    if index >= len(lines):
        return None, index
    if lines[index][1].startswith("- "):
        seq = []
        while index < len(lines) and lines[index][0] == indent and lines[index][1].startswith("- "):
            rest = lines[index][1][2:].strip()
            index += 1
            if ":" in rest and not rest.startswith(("{", "[")):
                key, value = rest.split(":", 1)
                item = {key.strip(): _parse_scalar(value)}
                if index < len(lines) and lines[index][0] > indent:
                    more, index = _parse_blocks(lines, index, lines[index][0])
                    if isinstance(more, dict):
                        item.update(more)
                seq.append(item)
            else:
                seq.append(_parse_scalar(rest))
        return seq, index
    mapping = {}
    while index < len(lines) and lines[index][0] == indent and not lines[index][1].startswith("- "):
        key, value = lines[index][1].split(":", 1)
        key = key.strip()
        value = value.strip()
        index += 1
        if value:
            mapping[key] = _parse_scalar(value)
        elif index < len(lines) and lines[index][0] > indent:
            child, index = _parse_blocks(lines, index, lines[index][0])
            mapping[key] = child
        else:
            mapping[key] = None
    return mapping, index


def load_schema(source):
    """Load a schema from a mapping, JSON text, or the v1 YAML subset."""
    if isinstance(source, dict):
        return source
    if isinstance(source, list):
        return {"messages": source}
    text = source.strip()
    if text.startswith("{"):
        return json.loads(text)
    lines = []
    for raw in text.splitlines():
        stripped = _strip_comment(raw)
        if not stripped.strip():
            continue
        indent = len(stripped) - len(stripped.lstrip())
        lines.append((indent, stripped.strip()))
    if not lines:
        raise ValueError("empty schema")
    data, _ = _parse_blocks(lines, 0, lines[0][0])
    return data


# --- Schema helpers -------------------------------------------------------

INT_TYPES = {
    "u8": (8, False, 0, 2**8 - 1),
    "u16": (16, False, 0, 2**16 - 1),
    "u32": (32, False, 0, 2**32 - 1),
    "u64": (64, False, 0, 2**64 - 1),
    "i8": (8, True, -(2**7), 2**7 - 1),
    "i16": (16, True, -(2**15), 2**15 - 1),
    "i32": (32, True, -(2**31), 2**31 - 1),
    "i64": (64, True, -(2**63), 2**63 - 1),
}
FLOAT_TYPES = {"f32": 32, "f64": 64}


class SchemaSet:
    def __init__(self, messages):
        self.messages = []
        for original in messages:
            message = dict(original)
            if "id" not in message:
                name = message["name"]
                if message.get("namespace"):
                    name = f"{message['namespace']}.{name}"
                message["id"] = message_id(name)
            self.messages.append(message)
        self.id_byte_present = len(self.messages) > 1

    @classmethod
    def from_source(cls, source):
        data = load_schema(source)
        messages = data["messages"] if "messages" in data else [data]
        return cls(messages)


def enum_for(message, type_name):
    for enum in message.get("enums", []):
        if enum["name"] == type_name:
            return enum
    return None


def element_type(type_spec):
    if isinstance(type_spec, str) and type_spec.startswith("list["):
        raise ValueError("list types are written as [u16], not list[u16]")
    if not isinstance(type_spec, (list, tuple)) or len(type_spec) != 1:
        raise ValueError(f"not a list type: {type_spec}")
    element = type_spec[0]
    if not isinstance(element, str):
        raise ValueError(f"not a list type: {type_spec}")
    return element


def field_kind(message, spec):
    type_name = spec["type"]
    if isinstance(type_name, (list, tuple)):
        return "list"
    if isinstance(type_name, str) and type_name.startswith("list["):
        raise ValueError("list types are written as [u16], not list[u16]")
    if type_name == "bool":
        return "bool"
    if type_name in INT_TYPES or type_name in FLOAT_TYPES:
        return "numeric"
    if enum_for(message, type_name):
        return "enum"
    if type_name == "string":
        return "string"
    raise ValueError(f"unknown type: {type_name}")


def is_numeric_type(type_name):
    return type_name in INT_TYPES or type_name in FLOAT_TYPES


def type_width(type_name):
    if type_name == "bool":
        return 1
    if type_name in INT_TYPES:
        return INT_TYPES[type_name][0]
    if type_name in FLOAT_TYPES:
        return FLOAT_TYPES[type_name]
    raise ValueError(f"no fixed width for {type_name}")


def type_bounds(type_name):
    return INT_TYPES[type_name][2:]


def ceil_log2(n):
    return 0 if n <= 1 else (n - 1).bit_length()


def predictor_kind(spec):
    predictor = spec.get("predictor")
    if not predictor:
        return None
    if "kind" in predictor:
        raise ValueError("predictor kind is spelled type, not kind")
    return predictor.get("type")


def predictor_fields(message):
    return [i for i, spec in enumerate(message["fields"]) if predictor_kind(spec)]


def field_period(message, spec, key):
    value = spec.get(key)
    if value is None:
        value = message.get("sync", {}).get(key)
    return value


# --- Quantise, cast and tolerance ----------------------------------------


def round_half_away(x):
    return math.floor(x + 0.5) if x >= 0 else -math.floor(-x + 0.5)


def quantise_q(v, spec):
    step = spec["quantise"]
    q = round_half_away(v / step)
    if "range" in spec:
        lo, hi = spec["range"]
        q_lo = round_half_away(lo / step)
        q_hi = round_half_away(hi / step)
    else:
        width = 32 if spec["type"] == "f32" else 64 if spec["type"] == "f64" else type_width(spec["type"])
        q_lo = -(2 ** (width - 1))
        q_hi = 2 ** (width - 1) - 1
    clamped = max(q_lo, min(q_hi, q))
    return clamped, clamped != q


def final_value(x, type_name):
    if type_name == "f32":
        return struct.unpack("<f", struct.pack("<f", x))[0]
    if type_name == "f64":
        return float(x)
    if type_name == "bool":
        return 1.0 if x >= 0.5 else 0.0
    if type_name in INT_TYPES:
        lo, hi = type_bounds(type_name)
        return float(max(lo, min(hi, round_half_away(x))))
    raise ValueError(f"no final value for {type_name}")


def quantised_value(q, spec):
    return final_value(q * spec["quantise"], spec["type"])


def raw_value(v, spec):
    return final_value(v, spec["type"])


def deliver(p, spec):
    if "quantise" in spec:
        q, _ = quantise_q(p, spec)
        return quantised_value(q, spec)
    return raw_value(p, spec)


def truth_value(v, spec, index):
    if not isinstance(v, (int, float)) or isinstance(v, bool):
        raise EncodeError("InvalidValue", index)
    value = float(v)
    if not math.isfinite(value):
        raise EncodeError("NonFinite", index)
    if "quantise" in spec:
        q, saturated = quantise_q(value, spec)
        return FinalValue(quantised_value(q, spec), q, saturated)
    return FinalValue(raw_value(value, spec))


def within_tol(truth, pred, tol):
    d = abs(truth - pred)
    a_ok = tol.get("abs") is None or d <= tol["abs"]
    r_ok = tol.get("rel") is None or d <= tol["rel"] * abs(truth)
    if tol.get("abs") is not None and tol.get("rel") is not None:
        return (a_ok and r_ok) if tol.get("mode", "all") == "all" else (a_ok or r_ok)
    return a_ok and r_ok


# --- Predictors -----------------------------------------------------------


def _check_non_monotonic(samples, t):
    if samples and t <= samples[-1][0]:
        raise ValueError("NonMonotonic")


class PolyPredictor:
    def __init__(self, kind, window):
        self.degree = {"linear": 1, "quadratic": 2, "cubic": 3}[kind]
        self.m = self.degree + 1
        self.window = window
        self.samples = []

    def update(self, t, x):
        _check_non_monotonic(self.samples, t)
        self.samples.append((int(t), float(x)))
        if len(self.samples) > self.window:
            del self.samples[0]

    def reset(self):
        self.samples = []

    def predict(self, t):
        if t is None or len(self.samples) < self.m:
            return None
        t0 = self.samples[0][0]
        span = float(self.samples[-1][0] - t0)
        if span == 0.0:
            return None
        d = self.degree
        b = [0.0] * (2 * d + 1)
        s = [0.0] * (2 * d + 1)
        for ti, xi in self.samples:
            u = float(ti - t0) / span
            pw = 1.0
            for k in range(2 * d + 1):
                if k <= d:
                    b[k] += xi * pw
                s[k] += pw
                pw *= u
        m = self.m
        a = [[s[r + c] for c in range(m)] for r in range(m)]
        rhs = b[:m]
        for col in range(m):
            piv = col
            best = abs(a[col][col])
            for r in range(col + 1, m):
                candidate = abs(a[r][col])
                if candidate > best:
                    best = candidate
                    piv = r
            if best < 1e-12:
                return None
            a[piv], a[col] = a[col], a[piv]
            rhs[piv], rhs[col] = rhs[col], rhs[piv]
            for r in range(col + 1, m):
                factor = a[r][col] / a[col][col]
                for c in range(col, m):
                    a[r][c] = a[r][c] - factor * a[col][c]
                rhs[r] = rhs[r] - factor * rhs[col]
        coef = [0.0] * m
        for r in range(m - 1, -1, -1):
            total = rhs[r]
            for c in range(r + 1, m):
                total = total - a[r][c] * coef[c]
            coef[r] = total / a[r][r]
        u = float(t - t0) / span
        result = coef[d]
        for k in range(d - 1, -1, -1):
            result = result * u + coef[k]
        return result if math.isfinite(result) else None

    def state_hash(self):
        return window_state_hash(self.samples)


class HoldLastPredictor:
    def __init__(self, window):
        self.window = window
        self.samples = []

    def update(self, t, x):
        _check_non_monotonic(self.samples, t)
        self.samples.append((int(t), float(x)))
        if len(self.samples) > self.window:
            del self.samples[0]

    def reset(self):
        self.samples = []

    def predict(self, t=None):
        return self.samples[-1][1] if self.samples else None

    def state_hash(self):
        return window_state_hash(self.samples)


class OpaqueHoldLastPredictor:
    def __init__(self, window=1):
        self.window = window
        self.has_value = False
        self.value = None

    def update(self, t, x):
        self.value = x
        self.has_value = True

    def reset(self):
        self.value = None
        self.has_value = False

    def predict(self, t=None):
        return self.value if self.has_value else None

    def state_hash(self):
        if not self.has_value:
            return fnv1a64(b"\x00")
        value = self.value
        data = bytearray(b"\x01")
        if isinstance(value, str):
            raw = value.encode("utf-8")
            data.extend(len(raw).to_bytes(8, "little"))
            for byte in raw:
                data.extend(byte.to_bytes(8, "little"))
        elif isinstance(value, list):
            data.extend(len(value).to_bytes(8, "little"))
            for item in value:
                data.extend(int(item).to_bytes(8, "little"))
        else:
            data.extend(int(value).to_bytes(8, "little"))
        return fnv1a64(bytes(data))


class EwmaPredictor:
    """Flat EWMA forecast, matching the Rust EwmaPredictor bit for bit."""

    def __init__(self, alpha):
        if not isinstance(alpha, (int, float)) or isinstance(alpha, bool):
            raise ValueError("ewma alpha must be a number")
        if not math.isfinite(alpha) or alpha <= 0.0 or alpha > 1.0:
            raise ValueError("ewma alpha must be finite and in (0, 1]")
        self.alpha = float(alpha)
        self.beta = 1.0 - self.alpha
        self.level = 0.0
        self.last_t = None
        self.count = 0

    def update(self, t, x):
        if self.last_t is not None and t <= self.last_t:
            raise ValueError("NonMonotonic")
        x = float(x)
        if self.count == 0:
            self.level = x
        else:
            self.level = self.alpha * x + self.beta * self.level
        self.last_t = int(t)
        self.count += 1

    def reset(self):
        self.level = 0.0
        self.last_t = None
        self.count = 0

    def predict(self, t=None):
        if self.count == 0 or not math.isfinite(self.level):
            return None
        return self.level

    def state_hash(self):
        data = bytearray(self.count.to_bytes(8, "little"))
        data.extend(f64_bits(self.alpha).to_bytes(8, "little"))
        data.extend((self.last_t if self.last_t is not None else 0).to_bytes(8, "little"))
        level = self.level if self.count else 0.0
        data.extend(f64_bits(level).to_bytes(8, "little"))
        return fnv1a64(bytes(data))


def make_predictor(kind, window=1, alpha=None, opaque=False):
    if kind == "hold_last":
        return OpaqueHoldLastPredictor() if opaque else HoldLastPredictor(window)
    if kind == "ewma":
        if alpha is None:
            raise ValueError("ewma predictor requires alpha")
        return EwmaPredictor(alpha)
    return PolyPredictor(kind, window)


# --- Field values and wire representation --------------------------------


def normalise_value(message, spec, raw, index):
    kind = field_kind(message, spec)
    if kind == "numeric":
        return truth_value(raw, spec, index)
    if kind == "bool":
        if not isinstance(raw, bool) and raw not in (0, 1):
            raise EncodeError("InvalidValue", index)
        value = bool(raw)
        return FinalValue(value, int(value))
    if kind == "enum":
        enum = enum_for(message, spec["type"])
        variants = enum["variants"]
        if isinstance(raw, str):
            if raw not in variants:
                raise EncodeError("InvalidValue", index)
            idx = variants.index(raw)
        else:
            idx = int(raw)
            if not 0 <= idx < len(variants):
                raise EncodeError("InvalidValue", index)
        return FinalValue(idx)
    if kind == "string":
        if not isinstance(raw, str):
            raise EncodeError("InvalidValue", index)
        encoded = raw.encode("utf-8")
        if len(encoded) > spec["max_len"]:
            raise EncodeError("TooLong", index)
        return FinalValue(raw, encoded)
    if kind == "list":
        if not isinstance(raw, list):
            raise EncodeError("InvalidValue", index)
        if len(raw) > spec["max_len"]:
            raise EncodeError("TooLong", index)
        child = dict(spec)
        child["type"] = element_type(spec["type"])
        child.pop("max_len", None)
        items = []
        saturated = False
        for i, item in enumerate(raw):
            final = normalise_value(message, child, item, index)
            items.append(final)
            saturated = saturated or final.saturated
        return FinalValue([item.value for item in items], [item.q for item in items], saturated, items)
    raise EncodeError("InvalidValue", index)


def element_spec(spec):
    child = dict(spec)
    child["type"] = element_type(spec["type"])
    child.pop("max_len", None)
    return child


def enum_width(message, spec):
    return max(1, ceil_log2(len(enum_for(message, spec["type"])["variants"])))


def quant_bounds(spec):
    step = spec["quantise"]
    if "range" in spec:
        lo, hi = spec["range"]
        return round_half_away(lo / step), round_half_away(hi / step)
    width = 32 if spec["type"] == "f32" else 64 if spec["type"] == "f64" else type_width(spec["type"])
    return -(2 ** (width - 1)), 2 ** (width - 1) - 1


def field_width(message, spec):
    kind = field_kind(message, spec)
    if kind == "enum":
        return enum_width(message, spec)
    if kind == "bool":
        return 1
    if "quantise" in spec:
        if "range" in spec:
            q_lo, q_hi = quant_bounds(spec)
            return max(1, ceil_log2(q_hi - q_lo + 1))
        if spec["type"] == "f32":
            return 32
        if spec["type"] == "f64":
            return 64
        return type_width(spec["type"])
    return type_width(spec["type"])


def wire_bits(message, spec, final):
    kind = field_kind(message, spec)
    if kind == "string":
        return 16 + 8 * len(final.q)
    if kind == "list":
        child = element_spec(spec)
        per = field_width(message, child)
        if field_kind(message, child) == "string":
            per = 16 + 8 * len(final.q)
        return 16 + per * len(final.items)
    return field_width(message, spec)


def _float_bits(value, type_name):
    if type_name == "f32":
        return struct.unpack("<I", struct.pack("<f", value))[0]
    return struct.unpack("<Q", struct.pack("<d", value))[0]


def write_field(buf, bit_pos, message, spec, final):
    kind = field_kind(message, spec)
    if kind == "string":
        raw = final.q
        write_bits(buf, bit_pos, 16, len(raw))
        bit_pos += 16
        for byte in raw:
            write_bits(buf, bit_pos, 8, byte)
            bit_pos += 8
        return bit_pos
    if kind == "list":
        child = element_spec(spec)
        write_bits(buf, bit_pos, 16, len(final.items))
        bit_pos += 16
        for item in final.items:
            bit_pos = write_field(buf, bit_pos, message, child, item)
        return bit_pos
    width = field_width(message, spec)
    if kind == "enum":
        write_bits(buf, bit_pos, width, int(final.value))
    elif kind == "bool":
        write_bits(buf, bit_pos, 1, 1 if final.value else 0)
    elif "quantise" in spec:
        if "range" in spec:
            q_lo, _ = quant_bounds(spec)
            write_bits(buf, bit_pos, width, int(final.q) - q_lo)
        else:
            write_bits(buf, bit_pos, width, int(final.q) & ((1 << width) - 1))
    elif spec["type"] in FLOAT_TYPES:
        write_bits(buf, bit_pos, width, _float_bits(float(final.value), spec["type"]))
    else:
        write_bits(buf, bit_pos, width, int(final.value) & ((1 << width) - 1))
    return bit_pos + width


def _signed(value, width):
    if value & (1 << (width - 1)):
        value -= 1 << width
    return value


def read_field(buf, bit_pos, message, spec, limit_bits):
    kind = field_kind(message, spec)
    if kind in ("string", "list"):
        if bit_pos + 16 > limit_bits:
            raise DecodeError("Malformed")
        length = read_bits(buf, bit_pos, 16)
        bit_pos += 16
        if length > spec["max_len"]:
            raise DecodeError("Malformed")
        if kind == "string":
            per = 8
        else:
            child = element_spec(spec)
            per = field_width(message, child)
        if bit_pos + length * per > limit_bits:
            raise DecodeError("Malformed")
        if kind == "string":
            raw = bytearray()
            for _ in range(length):
                raw.append(read_bits(buf, bit_pos, 8))
                bit_pos += 8
            return FinalValue(bytes(raw), bytes(raw)), bit_pos
        child = element_spec(spec)
        items = []
        values = []
        qs = []
        saturated = False
        for _ in range(length):
            item, bit_pos = read_field(buf, bit_pos, message, child, limit_bits)
            items.append(item)
            values.append(item.value)
            qs.append(item.q)
            saturated = saturated or item.saturated
        return FinalValue(values, qs, saturated, items), bit_pos

    width = field_width(message, spec)
    if bit_pos + width > limit_bits:
        raise DecodeError("Malformed")
    raw = read_bits(buf, bit_pos, width)
    bit_pos += width
    if kind == "enum":
        variants = enum_for(message, spec["type"])["variants"]
        if raw >= len(variants):
            raise DecodeError("Malformed")
        return FinalValue(raw), bit_pos
    if kind == "bool":
        return FinalValue(raw == 1, raw), bit_pos
    if "quantise" in spec:
        if "range" in spec:
            q_lo, _ = quant_bounds(spec)
            q = q_lo + raw
        else:
            q = _signed(raw, width)
        return FinalValue(quantised_value(q, spec), q), bit_pos
    if spec["type"] == "f32":
        value = struct.unpack("<f", struct.pack("<I", raw))[0]
        return FinalValue(final_value(value, "f32")), bit_pos
    if spec["type"] == "f64":
        value = struct.unpack("<d", struct.pack("<Q", raw))[0]
        return FinalValue(final_value(value, "f64")), bit_pos
    value = _signed(raw, width) if INT_TYPES[spec["type"]][1] else raw
    return FinalValue(final_value(float(value), spec["type"])), bit_pos


# --- Encoder --------------------------------------------------------------


@dataclass
class EncoderConfig:
    tick_ns: int = 1_000_000
    max_resets_per_frame: int = None


class Encoder:
    def __init__(self, schema_set, message_index, cfg=None):
        self.set = schema_set
        self.message_index = message_index
        self.message = schema_set.messages[message_index]
        self.cfg = cfg or EncoderConfig()
        self.fields = self.message["fields"]
        self.pred_indices = predictor_fields(self.message)
        self.preds = []
        self.since_refresh = []
        self.since_reset = []
        n = len(self.pred_indices)
        for i, field_index in enumerate(self.pred_indices):
            spec = self.fields[field_index]
            predictor = spec["predictor"]
            opaque = field_kind(self.message, spec) != "numeric"
            self.preds.append(
                make_predictor(
                    predictor["type"],
                    predictor.get("window", 1),
                    predictor.get("alpha"),
                    opaque,
                )
            )
            k = field_period(self.message, spec, "refresh")
            kr = field_period(self.message, spec, "reset")
            self.since_refresh.append((i * k) // n if k else 0)
            self.since_reset.append((i * kr) // n if kr else 0)
        self.seq = 0
        self.last_t = None
        self.started = False
        self.generation = 0
        self.default_cap = self._default_cap()

    def _default_cap(self):
        periods = [
            field_period(self.message, self.fields[i], "reset")
            for i in self.pred_indices
            if field_period(self.message, self.fields[i], "reset")
        ]
        if not periods:
            return 1
        n = len(self.pred_indices)
        return max(1, math.ceil(n / min(periods)))

    def plan(self, values, now_ns):
        if len(values) != len(self.fields):
            raise EncodeError("WrongValueCount")
        t = int(now_ns) // self.cfg.tick_ns
        if self.last_t is not None and t <= self.last_t:
            raise EncodeError("TimeNotAdvancing")
        finals = [
            normalise_value(self.message, spec, value, i)
            for i, (spec, value) in enumerate(zip(self.fields, values))
        ]
        resets_left = self.cfg.max_resets_per_frame
        if resets_left is None:
            resets_left = self.default_cap
        presence = []
        for slot, field_index in enumerate(self.pred_indices):
            spec = self.fields[field_index]
            kr = field_period(self.message, spec, "reset")
            k = field_period(self.message, spec, "refresh")
            reset_due = kr is not None and self.since_reset[slot] >= kr
            refresh_due = k is not None and self.since_refresh[slot] >= k
            if not self.started:
                code = Presence.RESET
            elif reset_due and resets_left > 0:
                code = Presence.RESET
                resets_left -= 1
            else:
                guess = self.preds[slot].predict(t)
                good = guess is not None and self._prediction_ok(spec, finals[field_index], guess)
                if good:
                    code = Presence.REFRESH if refresh_due else Presence.PREDICTED
                else:
                    code = Presence.INCLUDED
            presence.append(code)
        payload_bits = 0
        for field_index, spec in enumerate(self.fields):
            code = presence[self.pred_indices.index(field_index)] if field_index in self.pred_indices else None
            if code is None or code != Presence.PREDICTED:
                payload_bits += wire_bits(self.message, spec, finals[field_index])
        presence_bytes = (2 * len(self.pred_indices) + 7) // 8
        length = (1 if self.set.id_byte_present else 0) + 1 + 2 + presence_bytes + (payload_bits + 7) // 8 + 2
        return Plan(presence, finals, t, length, self.generation)

    def _prediction_ok(self, spec, final, guess):
        if field_kind(self.message, spec) != "numeric":
            return final.value == guess
        return within_tol(final.value, deliver(guess, spec), spec["tolerance"])

    def commit(self, plan, out):
        if plan.generation != self.generation:
            raise EncodeError("StalePlan")
        if plan.length > len(out):
            raise EncodeError("TooLarge")
        buf = bytearray(plan.length)
        offset = 0
        if self.set.id_byte_present:
            buf[offset] = self.message["id"]
            offset += 1
        buf[offset] = self.seq
        offset += 1
        buf[offset:offset + 2] = (plan.t & 0xFFFF).to_bytes(2, "little")
        offset += 2
        presence_bytes = (2 * len(self.pred_indices) + 7) // 8
        for slot, code in enumerate(plan.presence):
            write_bits(buf, offset * 8 + 2 * slot, 2, int(code))
        bit_pos = (offset + presence_bytes) * 8
        for field_index, spec in enumerate(self.fields):
            code = plan.presence[self.pred_indices.index(field_index)] if field_index in self.pred_indices else None
            if code is None or code != Presence.PREDICTED:
                bit_pos = write_field(buf, bit_pos, self.message, spec, plan.finals[field_index])
        crc = crc16(bytes(buf[:-2]))
        buf[-2:] = crc.to_bytes(2, "little")
        out[:plan.length] = buf
        counts = {"n_predicted": 0, "n_included": 0, "n_refresh": 0, "n_reset": 0}
        for slot, code in enumerate(plan.presence):
            field_index = self.pred_indices[slot]
            spec = self.fields[field_index]
            final = plan.finals[field_index]
            values = final.value
            if field_kind(self.message, spec) == "numeric":
                values = float(final.value)
            if code == Presence.PREDICTED:
                counts["n_predicted"] += 1
            elif code == Presence.INCLUDED:
                self.preds[slot].update(plan.t, values)
                counts["n_included"] += 1
            elif code == Presence.REFRESH:
                self.preds[slot].update(plan.t, values)
                self.since_refresh[slot] = 0
                counts["n_refresh"] += 1
            else:
                self.preds[slot].reset()
                self.preds[slot].update(plan.t, values)
                self.since_refresh[slot] = 0
                self.since_reset[slot] = 0
                counts["n_reset"] += 1
            if code != Presence.RESET:
                self.since_refresh[slot] += 1
            # The reset counter includes the committed Reset frame, so Reset -> Reset is K_R.
            self.since_reset[slot] += 1
        self.seq = (self.seq + 1) & 0xFF
        self.last_t = plan.t
        self.started = True
        self.generation += 1
        return EncodeInfo(plan.length, counts["n_predicted"], counts["n_included"], counts["n_refresh"], counts["n_reset"], [not f.saturated for f in plan.finals])

    def encode(self, values, now_ns, out):
        return self.commit(self.plan(values, now_ns), out)

    def state_hashes(self):
        return [pred.state_hash() for pred in self.preds]


# --- Decoder --------------------------------------------------------------


@dataclass
class DecoderConfig:
    resync_n: int = RESYNC_N


class _MessageState:
    def __init__(self, message, resync_n):
        self.message = message
        self.resync_n = resync_n
        self.pred_indices = predictor_fields(message)
        self.preds = []
        for field_index in self.pred_indices:
            spec = message["fields"][field_index]
            predictor = spec["predictor"]
            opaque = field_kind(message, spec) != "numeric"
            self.preds.append(
                make_predictor(
                    predictor["type"],
                    predictor.get("window", 1),
                    predictor.get("alpha"),
                    opaque,
                )
            )
        self.states = [FieldState.UNKNOWN for _ in self.pred_indices]
        self.expected_seq = 0
        self.last_wire_ticks = None
        self.last_t = None
        self.stale_run = 0
        self.last_stale_seq = 0


class Decoder:
    def __init__(self, schema_set, cfg=None):
        self.set = schema_set
        self.cfg = cfg or DecoderConfig()
        self.states = [_MessageState(message, self.cfg.resync_n) for message in schema_set.messages]
        self.crc_fail_streak = 0

    def parse(self, frame):
        header = 1 if self.set.id_byte_present else 0
        if len(frame) < header + 4:
            raise DecodeError("TooShort")
        if crc16(bytes(frame[:-2])) != int.from_bytes(frame[-2:], "little"):
            self.crc_fail_streak += 1
            raise DecodeError("CrcMismatch")
        self.crc_fail_streak = 0
        if header:
            idx = next((i for i, m in enumerate(self.set.messages) if m["id"] == frame[0]), None)
            if idx is None:
                raise DecodeError("UnknownMessage")
            offset = 1
        else:
            idx = 0
            offset = 0
        if len(frame) < offset + 4:
            raise DecodeError("TooShort")
        seq = frame[offset]
        wire_ticks = int.from_bytes(frame[offset + 1:offset + 3], "little")
        offset += 3
        state = self.states[idx]
        presence_bytes = (2 * len(state.pred_indices) + 7) // 8
        if len(frame) < offset + presence_bytes + 2:
            raise DecodeError("TooShort")
        presence = []
        for slot in range(len(state.pred_indices)):
            presence.append(Presence(read_bits(frame, offset * 8 + 2 * slot, 2)))
        unused = presence_bytes * 8 - 2 * len(state.pred_indices)
        if unused and read_bits(frame, offset * 8 + 2 * len(state.pred_indices), unused) != 0:
            raise DecodeError("Malformed")
        limit_bits = (len(frame) - 2) * 8
        bit_pos = (offset + presence_bytes) * 8
        finals = [None] * len(state.message["fields"])
        for field_index, spec in enumerate(state.message["fields"]):
            if field_index in state.pred_indices:
                slot = state.pred_indices.index(field_index)
                if presence[slot] == Presence.PREDICTED:
                    continue
            final, bit_pos = read_field(frame, bit_pos, state.message, spec, limit_bits)
            finals[field_index] = final
        payload_start = (offset + presence_bytes) * 8
        consumed_bytes = (bit_pos - payload_start + 7) // 8
        if offset + presence_bytes + consumed_bytes != len(frame) - 2:
            raise DecodeError("Malformed")
        for final in finals:
            if final is not None and isinstance(final.value, bytes):
                try:
                    text = final.value.decode("utf-8")
                except UnicodeDecodeError as exc:
                    raise DecodeError("Malformed") from exc
                final.value = text
                final.q = final.value.encode("utf-8")
        return Parsed(idx, seq, wire_ticks, presence, finals)

    def feed(self, frame):
        parsed = self.parse(frame)
        return self._apply(parsed)

    def _apply(self, parsed):
        state = self.states[parsed.message_index]
        first = state.last_t is None
        missed = 0
        late_counters = None
        if not first:
            d = (parsed.seq - state.expected_seq) & 0xFF
            if d >= SEQ_HALF:
                consecutive = state.stale_run > 0 and parsed.seq == ((state.last_stale_seq + 1) & 0xFF)
                new_run = state.stale_run + 1 if consecutive else 1
                late_counters = (new_run, parsed.seq)
                if new_run < state.resync_n:
                    state.stale_run, state.last_stale_seq = late_counters
                    raise DecodeError("StaleFrame")
                first = True
            else:
                missed = d
        if first:
            t = parsed.wire_ticks
            missed = 0
        else:
            dt = (parsed.wire_ticks - state.last_wire_ticks) & 0xFFFF
            if dt == 0:
                raise DecodeError("Malformed")
            t = state.last_t + dt
        if late_counters is not None:
            state.stale_run, state.last_stale_seq = late_counters
        state.stale_run = 0
        if first:
            for pred in state.preds:
                pred.reset()
        if first or missed > 0:
            state.states = [FieldState.UNKNOWN for _ in state.states]
        out = []
        resynced = False
        for field_index, spec in enumerate(state.message["fields"]):
            if field_index not in state.pred_indices:
                out.append({"validity": VALIDITY_NAMES[Validity.VALID], "value": parsed.finals[field_index].value})
                continue
            slot = state.pred_indices.index(field_index)
            code = parsed.presence[slot]
            pred = state.preds[slot]
            final = parsed.finals[field_index]
            if code == Presence.PREDICTED:
                guess = pred.predict(t) if state.states[slot] == FieldState.TRUSTED else None
                if guess is None:
                    out.append({"validity": VALIDITY_NAMES[Validity.UNKNOWN], "value": None})
                    state.states[slot] = FieldState.UNKNOWN
                else:
                    value = guess if field_kind(state.message, spec) != "numeric" else deliver(guess, spec)
                    out.append({"validity": VALIDITY_NAMES[Validity.PREDICTED], "value": value})
            elif code == Presence.INCLUDED:
                pred.update(t, final.value)
                out.append({"validity": VALIDITY_NAMES[Validity.VALID], "value": final.value})
            elif code == Presence.REFRESH:
                if state.states[slot] == FieldState.TRUSTED:
                    guess = pred.predict(t)
                    if guess is None or not self._prediction_ok(state.message, spec, final, guess):
                        state.states[slot] = FieldState.RESYNC
                        resynced = True
                pred.update(t, final.value)
                out.append({"validity": VALIDITY_NAMES[Validity.VALID], "value": final.value})
            else:
                pred.reset()
                pred.update(t, final.value)
                state.states[slot] = FieldState.TRUSTED
                out.append({"validity": VALIDITY_NAMES[Validity.VALID], "value": final.value})
        state.last_wire_ticks = parsed.wire_ticks
        state.last_t = t
        state.expected_seq = (parsed.seq + 1) & 0xFF
        return Decoded(parsed.message_index, out, missed, resynced)

    def _prediction_ok(self, message, spec, final, guess):
        if field_kind(message, spec) != "numeric":
            return final.value == guess
        return within_tol(final.value, deliver(guess, spec), spec["tolerance"])
