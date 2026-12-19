//! Protobuf types generated from `proto/*.proto` by `build.rs`.

#![allow(clippy::all, clippy::pedantic, missing_docs)]

pub mod securemessage {
    include!(concat!(env!("OUT_DIR"), "/securemessage.rs"));
}

pub mod securegcm {
    include!(concat!(env!("OUT_DIR"), "/securegcm.rs"));
}

/// Nearby Connections transport frames (`location.nearby.connections`).
pub mod connections {
    include!(concat!(env!("OUT_DIR"), "/location.nearby.connections.rs"));
}

/// Nearby Sharing frames (`sharing.nearby`), carried as BYTES payloads.
pub mod sharing {
    include!(concat!(env!("OUT_DIR"), "/sharing.nearby.rs"));
}
