//! Small helpers shared by the native front-ends (desktop, CLI and server).
//!
//! Nothing here is needed by [`collage_core`]: that crate must stay usable in the browser, while
//! these helpers assume a real filesystem, a terminal and a clock.
//!
//! | module | responsibility |
//! | --- | --- |
//! | [`logging`] | leveled stderr output mirrored into an in-app ring buffer |
//! | [`paths`] | export filenames, extension normalisation, folder scanning, short path display |

pub mod logging;
pub mod paths;

pub use logging::{Entry, LogStore, init, utc_compact_timestamp, utc_time_string};
pub use paths::{default_export_name, ensure_output_path, format_path, unique_sibling};
