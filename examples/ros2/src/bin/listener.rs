//! `r2r` subscriber that decodes predsync frames.

use std::{error::Error, time::Duration};

use futures::{executor::LocalPool, stream::StreamExt, task::LocalSpawnExt};
use predsync_ros2_example::{TOPIC, decode_frame, make_decoder, qos_profile, schema_set};
use r2r::std_msgs::msg::UInt8MultiArray;

fn main() -> Result<(), Box<dyn Error>> {
    let context = r2r::Context::create()?;
    let mut node = r2r::Node::create(context, "predsync_listener", "")?;
    let mut subscription = node.subscribe::<UInt8MultiArray>(TOPIC, qos_profile())?;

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
        let mut decoder = match make_decoder(&set) {
            Ok(decoder) => decoder,
            Err(error) => {
                eprintln!("decoder error: {error}");
                return;
            }
        };
        while let Some(message) = subscription.next().await {
            match decode_frame(&mut decoder, &message.data) {
                Some(value) => println!("decoded {value:?}"),
                None => eprintln!("dropped frame"),
            }
        }
    })?;

    loop {
        node.spin_once(Duration::from_millis(100));
        pool.run_until_stalled();
    }
}
