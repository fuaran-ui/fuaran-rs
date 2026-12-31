//! The canonical `Node` / `TreeOp` codec of the `fuaran-rs` host: the typed
//! wire model ([`model`]), the structural decoder ([`decode_node`] /
//! [`decode_op`] — six-code [`DecodeError`] envelope, `$`-rooted paths), and
//! the byte-stable canonical encoder ([`encode_node`] / [`encode_op`]).
//! Certified against the shared conformance corpus by `tests/conformance.rs`.

mod decode;
mod encode;
// The structural layer, generated from the corpus's `idl.json` (see
// `idl_codegen`). Written by the generator, not by rustfmt.
#[rustfmt::skip]
mod generated;
/// Grid edits as columnar ops (WIRE_FORMAT §3.2, "Edits as column ops — GridEdit").
pub mod grid_edit;
#[cfg(feature = "idl-codegen")]
#[doc(hidden)]
pub mod idl_codegen;
pub mod knots;
mod model;
mod result;

pub(crate) use decode::coerce;
pub(crate) use decode::live_data_source;
pub(crate) use decode::{MAX_DRAWING_HANDLES, document_bytes_error, parse_failure};
#[cfg(test)]
pub(crate) use decode::{ReadBindings, read_bindings};
pub use decode::{decode_node, decode_op, is_hex_colour};
pub use encode::{encode_node, encode_op};
pub use model::*;
// The schema operations and the unit algebra a schema entry's metadata is
// read through (Phase 2207, WIRE_FORMAT §3.6.26).
pub use crate::core::{schema, unit};
pub use result::{DecodeError, DecodeErrorCode};
