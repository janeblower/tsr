//! Parsers and writers of wire formats. They take and fill byte slices and do no I/O; what they
//! are given is hostile, so every length and offset is checked before it is used.

pub mod authority;
pub mod bencode;
pub mod chunked;
pub mod dns;
pub mod extension;
pub mod head;
pub mod holepunch;
pub mod json;
pub mod krpc;
pub mod link;
pub mod magnet;
pub mod metadata;
pub mod mse;
pub mod multipart;
pub mod peer;
pub mod pex;
pub mod range;
pub mod torrent;
pub mod tracker;
pub mod url;
pub mod xml;
