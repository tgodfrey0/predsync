# ROS 2 example

Two `r2r` nodes exchange predsync frames on a `std_msgs/msg/UInt8MultiArray`
topic with best-effort reliability, volatile durability and a queue depth of 5.
The example uses the Rust core and generated Rust wrappers; it does not need a
Python ROS 2 binding or a colcon package.

## Build and run

Source a supported ROS 2 installation (for example Jazzy) before building. The
`r2r` build needs ROS 2 C introspection libraries and `libclang`; `cargo build`
is otherwise sufficient.

```sh
source /opt/ros/jazzy/setup.bash
pixi run examples-ros2-build
cargo run --manifest-path examples/ros2/Cargo.toml --features ros2 --bin talker
# in another shell
cargo run --manifest-path examples/ros2/Cargo.toml --features ros2 --bin listener
```

`IDL_PACKAGE_FILTER=std_msgs` is set in this directory's `.cargo/config.toml`
and by the pixi build task, so `r2r` only generates bindings for the message
package used here.

The talker prints an encode summary when Ctrl-C stops it. It reports median,
mean and a 95% confidence interval for predicted fields per frame, byte savings
and percentage size reduction. A maximum/mean message-size line precedes the
overall figure. The baseline is a fresh encoder for the same tick, i.e. the cost
of sending every true value in every frame. The CI uses a seeded bootstrap, so
repeated runs are comparable.

The codec library (`src/lib.rs`) is independent of ROS 2 and is tested with:

```sh
pixi run examples-ros2
```

That test does not require a sourced ROS 2 installation. It owns one encoder
and one decoder and round-trips three frames through the generated telemetry
wrapper. The `ros2` Cargo feature is what enables the `r2r` dependencies and the
two nodes; the default feature set intentionally excludes them.

Use one decoder per publisher. The predsync message ID selects a message type,
not a sender, and the example uses a single talker.
