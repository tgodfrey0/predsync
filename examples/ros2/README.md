# ROS 2 example

Two `rclpy` nodes exchange predsync frames on a `std_msgs/msg/UInt8MultiArray`
topic with best-effort reliability, volatile durability and a queue depth of 5.

```sh
# source a ROS 2 installation that provides rclpy and std_msgs first
source /opt/ros/jazzy/setup.bash
pixi run python-build
ros2 run predsync_ros2 talker
# in another shell
ros2 run predsync_ros2 listener
```

The codec helper (`ros2_example/codec.py`) is independent of ROS 2 and is tested
with:

```sh
python -m unittest discover -s examples/ros2 -t examples/ros2 -p 'test_*.py' -v
```

`rclpy` is not a pixi dependency. Use a ROS 2 distribution whose Python matches
the pixi environment (Jazzy or newer for Python 3.11+). The `predsync` wheel is
abi3 and supports CPython 3.10 and newer.

Use one decoder per publisher. The predsync message ID selects a message type,
not a sender, and the example uses a single talker.
