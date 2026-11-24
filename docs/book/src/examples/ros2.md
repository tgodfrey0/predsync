# ROS 2 example

`examples/ros2/` wraps the Python bindings in `rclpy` nodes. It demonstrates one
practical host without making predsync a ROS 2 package.

```sh
# static and codec self-test; does not require ROS 2
python -m unittest discover -s examples/ros2 -t examples/ros2 -p 'test_*.py' -v

# with ROS 2 installed and sourced
ros2 run predsync_ros2 talker
ros2 run predsync_ros2 listener
```

The codec helper (`ros2_example/codec.py`) is pure Python apart from the
`predsync` extension. It owns one encoder and one decoder and converts between
Python values and UDP-style byte payloads. Unit tests round-trip three frames
through it without importing `rclpy`.

The nodes publish and subscribe `std_msgs.msg.UInt8MultiArray` with:
- `BestEffort` reliability;
- `volatile` durability;
- a queue depth of 5.

Best effort is appropriate because predsync already handles loss and does not
benefit from ROS 2 retransmission. Each datagram-sized message contains exactly
one predsync frame.

If you have several publishers, create one decoder per publisher topic or
include a sender identity in your own message wrapper. The message ID in a
predsync frame identifies a message type, not a sender.
