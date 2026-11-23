#![cfg_attr(not(test), no_std)]

extern crate alloc;

include!(concat!(env!("OUT_DIR"), "/telemetry.rs"));
