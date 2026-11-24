"""Minimal rclpy subscriber that decodes predsync frames."""

import rclpy
from rclpy.node import Node
from rclpy.qos import DurabilityPolicy, QoSProfile, ReliabilityPolicy
from std_msgs.msg import UInt8MultiArray

from .codec import decode, from_message_data, make_decoder
from .talker import TOPIC


def example_qos() -> QoSProfile:
    """Match the talker's best-effort, volatile QoS."""
    return QoSProfile(
        depth=5,
        reliability=ReliabilityPolicy.BEST_EFFORT,
        durability=DurabilityPolicy.VOLATILE,
    )


class Listener(Node):
    """Decode and log telemetry frames."""

    def __init__(self) -> None:
        super().__init__("predsync_listener")
        self.decoder = make_decoder()
        self.subscription = self.create_subscription(
            UInt8MultiArray, TOPIC, self.on_frame, example_qos()
        )

    def on_frame(self, message: UInt8MultiArray) -> None:
        """Feed exactly one frame to the decoder."""
        value = decode(self.decoder, from_message_data(message.data))
        if value is None:
            self.get_logger().warn("dropped frame")
        else:
            self.get_logger().info(f"decoded {value}")


def main() -> None:
    """Run the node until interrupted."""
    rclpy.init()
    node = Listener()
    try:
        rclpy.spin(node)
    finally:
        node.destroy_node()
        rclpy.shutdown()
