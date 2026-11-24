//! `r2r` publisher that sends one predsync frame per timer tick.

use std::{error::Error, time::Duration};

use futures::{executor::LocalPool, task::LocalSpawnExt};
use predsync_ros2_example::{TOPIC, encode_frame, make_encoder, qos_profile, sample, schema_set};
use r2r::std_msgs::msg::{MultiArrayLayout, UInt8MultiArray};

fn main() -> Result<(), Box<dyn Error>> {
    let context = r2r::Context::create()?;
    let mut node = r2r::Node::create(context, "predsync_talker", "")?;
    let publisher = node.create_publisher::<UInt8MultiArray>(TOPIC, qos_profile())?;
    let mut timer = node.create_wall_timer(Duration::from_millis(10))?;

    let mut pool = LocalPool::new();
    let spawner = pool.spawner();
    spawner.spawn_local(async move {
        let set = match schema_set() {
            Ok(set) => set,
            Err(error) => {
                eprintln!("schema error: {error}");
                return;
            }
        };
        let mut encoder = match make_encoder(&set) {
            Ok(encoder) => encoder,
            Err(error) => {
                eprintln!("encoder error: {error}");
                return;
            }
        };
        let mut index = 0u64;
        loop {
            if timer.tick().await.is_err() {
                break;
            }
            match encode_frame(&mut encoder, index) {
                Ok(frame) => {
                    let message = UInt8MultiArray {
                        layout: MultiArrayLayout {
                            dim: Vec::new(),
                            data_offset: 0,
                        },
                        data: frame,
                    };
                    if let Err(error) = publisher.publish(&message) {
                        eprintln!("publish error: {error}");
                    }
                    println!("published {:?}", sample(index));
                    index += 1;
                }
                Err(error) => eprintln!("encode error: {error}"),
            }
        }
    })?;

    loop {
        node.spin_once(Duration::from_millis(100));
        pool.run_until_stalled();
    }
}
