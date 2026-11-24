"""Minimal rclpy publisher that sends one predsync frame per timer tick."""

import rclpy
from rclpy.node import Node
from rclpy.qos import DurabilityPolicy, QoSProfile, ReliabilityPolicy
from std_msgs.msg import UInt8MultiArray

from .codec import encode, make_encoder, sample, to_message_data

TOPIC = "predsync_frames"


def example_qos() -> QoSProfile:
    """Best-effort, volatile QoS with a short queue."""
    return QoSProfile(
        depth=5,
        reliability=ReliabilityPolicy.BEST_EFFORT,
        durability=DurabilityPolicy.VOLATILE,
    )


class Talker(Node):
    """Publish deterministic telemetry frames."""

    def __init__(self) -> None:
        super().__init__("predsync_talker")
        self.publisher = self.create_publisher(UInt8MultiArray, TOPIC, example_qos())
        self.encoder = make_encoder()
        self.index = 0
        self.timer = self.create_timer(0.01, self.tick)

    def tick(self) -> None:
        """Encode and publish one frame."""
        frame = encode(self.encoder, self.index)
        self.publisher.publish(UInt8MultiArray(data=to_message_data(frame)))
        self.get_logger().info(f"published {sample(self.index)}")
        self.index += 1


def main() -> None:
    """Run the node until interrupted."""
    rclpy.init()
    node = Talker()
    try:
        rclpy.spin(node)
    finally:
        node.destroy_node()
        rclpy.shutdown()
