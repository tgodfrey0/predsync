#!/usr/bin/env python3
"""Predsync telemetry over a one-way UDP link.

Three modes:

    python telemetry_udp.py self-test
    python telemetry_udp.py send 127.0.0.1:9000 1000
    python telemetry_udp.py receive 127.0.0.1:9000 1000

The sender prints mean, median and a 95% confidence interval for predicted
fields, byte savings and percentage size reduction when it is stopped (Ctrl-C
or after the frame count). It also prints the maximum and mean message size.
"""

from __future__ import annotations

import argparse
import random
import signal
import socket
import statistics
import sys
import time
from dataclasses import dataclass
from typing import Sequence

import predsync
from predsync.generated import Telemetry, TelemetryMode

TICK_NS = 1_000_000
RECEIVE_TIMEOUT_S = 1.0
BOOTSTRAP_RESAMPLES = 2000
BOOTSTRAP_SEED = 20261124


def sample(tick: int) -> Telemetry:
    """A slowly moving sample with one step that exercises recovery."""
    step = 5.0 if tick >= 7 else 0.0
    return Telemetry(
        x=round(1.25 + 0.01 * tick + step, 2),
        mode=TelemetryMode.Active,
        label="nominal",
        samples=[7 + tick % 3, 8, 9],
    )


class LossyLink:
    """Deterministic one-way link that drops every Nth frame."""

    def __init__(self, drop_every: int = 8) -> None:
        self.drop_every = drop_every
        self.sent = 0
        self.delivered = 0

    def send(self, frame: bytes) -> bytes | None:
        self.sent += 1
        if self.sent % self.drop_every == 0:
            return None
        self.delivered += 1
        return frame


def self_test() -> None:
    """Run a lossy round trip without network access or external state."""
    encoder = predsync.Encoder(
        Telemetry.schema_yaml,
        message=Telemetry.message_index,
        tick_ns=TICK_NS,
    )
    decoder = predsync.Decoder(
        Telemetry.schema_yaml,
        message=Telemetry.message_index,
        resync_n=1,
    )
    link = LossyLink()
    saw_gap = False
    saw_unknown = False
    clean_streak = 0
    recovered_at: int | None = None

    for tick in range(40):
        value = sample(tick)
        frame, info = encoder.encode(value.to_values(), tick * TICK_NS)
        delivered = link.send(frame)
        if delivered is None:
            print(f"tick {tick:2d}: dropped by link")
            continue

        decoded = decoder.feed(delivered)
        validities = [field["validity"] for field in decoded.fields]
        if decoded.missed:
            saw_gap = True
        if "Unknown" in validities:
            saw_unknown = True

        trusted_now = "Unknown" not in validities and (
            Telemetry.from_values(decoded.values()) == value
        )
        if saw_gap and trusted_now:
            clean_streak += 1
            if clean_streak == 3 and recovered_at is None:
                recovered_at = tick - 2
        else:
            clean_streak = 0

        if tick < link.drop_every:
            assert trusted_now

        if tick in (0, 7, 8, 32, 39):
            print(
                f"tick {tick:2d}: {len(frame)} B, "
                f"{info['n_predicted']} predicted / "
                f"{info['n_included']} included / "
                f"{info['n_refresh']} refresh / "
                f"{info['n_reset']} reset, "
                f"validity={validities}, "
                f"missed={decoded.missed}, resynced={decoded.resynced}"
            )

    assert saw_gap, "the simulated link did not drop a frame"
    assert saw_unknown, "a gap did not mark predictor fields Unknown"
    assert recovered_at is not None, "the decoder did not recover"
    print(
        f"self-test OK: {link.delivered}/{link.sent} frames delivered, "
        f"recovered at tick {recovered_at}"
    )


@dataclass(frozen=True)
class Summary:
    count: int
    mean: float
    median: float
    ci_low: float
    ci_high: float


def summarise(values: Sequence[float], unit: str, title: str) -> Summary:
    """Mean, median and bootstrap percentile CI of the mean.

    Bootstrapping keeps the example standard-library only and deterministic.
    """
    if not values:
        raise ValueError("cannot summarise an empty sample")

    rng = random.Random(BOOTSTRAP_SEED)
    n = len(values)
    means = sorted(
        sum(rng.choices(values, k=n)) / n for _ in range(BOOTSTRAP_RESAMPLES)
    )
    low_index = int(0.025 * BOOTSTRAP_RESAMPLES)
    high_index = int(0.975 * BOOTSTRAP_RESAMPLES) - 1
    summary = Summary(
        count=n,
        mean=statistics.fmean(values),
        median=statistics.median(values),
        ci_low=means[low_index],
        ci_high=means[high_index],
    )
    print(f"\n{title} over {summary.count} encoded frames ({unit}):")
    print(f"  median  {summary.median:8.2f}")
    print(f"  mean    {summary.mean:8.2f}")
    print(
        f"  95% CI  {summary.ci_low:8.2f} .. {summary.ci_high:8.2f} "
        f"(bootstrap of the mean, seed={BOOTSTRAP_SEED})"
    )
    return summary


def print_stats(
    predicted: Sequence[int],
    savings: Sequence[int],
    reductions: Sequence[float],
    baselines: Sequence[int],
    frame_sizes: Sequence[int],
) -> None:
    if not predicted:
        print("\nNo frames encoded; no statistics to report.")
        return

    # A second Ctrl-C while computing the bootstrap must not truncate output.
    previous_handler = signal.getsignal(signal.SIGINT)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    try:
        summarise(predicted, "fields/frame", "Fields predicted")
        summarise(savings, "bytes/frame", "Byte savings vs a full-value frame")
        summarise(reductions, "%", "Size reduction vs a full-value frame")

        if frame_sizes:
            print(
                f"\nMax message size: {max(frame_sizes)}B, "
                f"mean message size: {statistics.fmean(frame_sizes):.2f}B"
            )

        total_saved = sum(savings)
        total_baseline = sum(baselines)
        if total_baseline:
            overall = 100.0 * total_saved / total_baseline
            print(
                f"\nOverall: {overall:.2f}% fewer bytes "
                f"({total_saved} B saved of {total_baseline} B baseline)"
            )
    finally:
        if previous_handler is not None:
            signal.signal(signal.SIGINT, previous_handler)


def full_value_frame(value: Telemetry, now_ns: int) -> bytes:
    """Baseline: a fresh encoder must send every field in its first frame."""
    baseline = predsync.Encoder(
        Telemetry.schema_yaml,
        message=Telemetry.message_index,
        tick_ns=TICK_NS,
    )
    frame, _info = baseline.encode(value.to_values(), now_ns)
    return frame


def send(host: str, port: int, count: int) -> None:
    encoder = predsync.Encoder(
        Telemetry.schema_yaml,
        message=Telemetry.message_index,
        tick_ns=TICK_NS,
    )
    predicted: list[int] = []
    savings: list[int] = []
    reductions: list[float] = []
    baselines: list[int] = []
    frame_sizes: list[int] = []
    sent = 0

    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        try:
            for tick in range(count):
                value = sample(tick)
                now_ns = tick * TICK_NS
                frame, info = encoder.encode(value.to_values(), now_ns)
                baseline = len(full_value_frame(value, now_ns))
                saving = baseline - len(frame)
                sock.sendto(frame, (host, port))
                sent += 1
                predicted.append(int(info["n_predicted"]))
                savings.append(saving)
                reductions.append(100.0 * saving / baseline)
                baselines.append(baseline)
                frame_sizes.append(len(frame))
                if sent % 20 == 0:
                    print(
                        f"sent {sent}/{count}: {len(frame)} B, "
                        f"{info['n_predicted']} fields predicted"
                    )
                time.sleep(TICK_NS / 1_000_000_000)
        except KeyboardInterrupt:
            print(f"\nInterrupted after {sent} frames.")
        finally:
            print_stats(predicted, savings, reductions, baselines, frame_sizes)


def receive(host: str, port: int, count: int) -> None:
    # The message ID selects a message type, not a sender: keep one decoder
    # per remote address.
    decoders: dict[tuple[str, int], predsync.Decoder] = {}
    received = 0

    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind((host, port))
        sock.settimeout(RECEIVE_TIMEOUT_S)
        print(f"listening on {host}:{port}; Ctrl-C to stop")
        try:
            while received < count:
                try:
                    frame, peer = sock.recvfrom(4096)
                except socket.timeout:
                    continue

                decoder = decoders.setdefault(
                    peer,
                    predsync.Decoder(
                        Telemetry.schema_yaml,
                        message=Telemetry.message_index,
                        resync_n=1,
                    ),
                )
                try:
                    decoded = decoder.feed(frame)
                except predsync.DecodeError as error:
                    print(f"rejected frame from {peer}: {error.kind}")
                    continue

                validities = [
                    field["validity"] for field in decoded.fields
                ]
                flags = ""
                if decoded.missed:
                    flags += " MISSED"
                if decoded.resynced:
                    flags += " RESYNC"
                received += 1
                print(
                    f"#{received} from {peer}: {decoded.values()} "
                    f"[{', '.join(validities)}]{flags}"
                )
        except KeyboardInterrupt:
            print(f"\nInterrupted after {received} frames.")
        finally:
            print(f"received {received} frames from {len(decoders)} sender(s)")


def endpoint(text: str) -> tuple[str, int]:
    host, separator, port_text = text.rpartition(":")
    if not separator or not host or not port_text.isdigit():
        raise argparse.ArgumentTypeError(f"expected HOST:PORT, got {text!r}")
    return host, int(port_text)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)

    commands.add_parser("self-test", help="run a deterministic lossy round trip")

    sender = commands.add_parser("send", help="send telemetry frames over UDP")
    sender.add_argument("endpoint", type=endpoint)
    sender.add_argument("count", type=int, nargs="?", default=1000)

    receiver = commands.add_parser("receive", help="receive telemetry frames")
    receiver.add_argument("endpoint", type=endpoint)
    receiver.add_argument("count", type=int, nargs="?", default=1000)

    args = parser.parse_args(argv)
    if args.command == "self-test":
        self_test()
    elif args.command == "send":
        send(*args.endpoint, args.count)
    else:
        receive(*args.endpoint, args.count)
    return 0


if __name__ == "__main__":
    sys.exit(main())
