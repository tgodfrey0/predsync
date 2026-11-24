//! `r2r` publisher that sends one predsync frame per timer tick.

use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures::{executor::LocalPool, task::LocalSpawnExt};
use predsync_ros2_example::{
    TOPIC, encode_frame_with_info, full_value_frame_len, make_encoder, qos_profile, sample,
    schema_set, stats,
};
use r2r::std_msgs::msg::{MultiArrayLayout, UInt8MultiArray};

fn main() -> Result<(), Box<dyn Error>> {
    let context = r2r::Context::create()?;
    let mut node = r2r::Node::create(context, "predsync_talker", "")?;
    let publisher = node.create_publisher::<UInt8MultiArray>(TOPIC, qos_profile())?;
    let mut timer = node.create_wall_timer(Duration::from_millis(10))?;

    stats::interrupt::install();
    let done = Arc::new(AtomicBool::new(false));
    let task_done = done.clone();

    let mut pool = LocalPool::new();
    let spawner = pool.spawner();
    spawner.spawn_local(async move {
        let set = match schema_set() {
            Ok(set) => set,
            Err(error) => {
                eprintln!("schema error: {error}");
                task_done.store(true, Ordering::SeqCst);
                return;
            }
        };
        let mut encoder = match make_encoder(&set) {
            Ok(encoder) => encoder,
            Err(error) => {
                eprintln!("encoder error: {error}");
                task_done.store(true, Ordering::SeqCst);
                return;
            }
        };
        let mut recorded = stats::EncodeStats::new();
        let mut index = 0u64;
        loop {
            if stats::interrupt::received() {
                break;
            }
            if timer.tick().await.is_err() {
                break;
            }
            let (frame, info) = match encode_frame_with_info(&mut encoder, index) {
                Ok(result) => result,
                Err(error) => {
                    eprintln!("encode error: {error}");
                    continue;
                }
            };
            let baseline = match full_value_frame_len(&set, index) {
                Ok(len) => len,
                Err(error) => {
                    eprintln!("baseline error: {error}");
                    continue;
                }
            };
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
            recorded.record(info.n_predicted, info.len, baseline);
            index += 1;
        }
        if stats::interrupt::received() {
            println!("\nInterrupted after {} frames.", recorded.frames());
        }
        recorded.report();
        task_done.store(true, Ordering::SeqCst);
    })?;

    loop {
        node.spin_once(Duration::from_millis(100));
        pool.run_until_stalled();
        if done.load(Ordering::SeqCst) {
            break;
        }
    }
    Ok(())
}
